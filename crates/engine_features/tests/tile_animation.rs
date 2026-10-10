#[path = "../examples/support/tile_animation.rs"]
mod demo;
use engine_core::{Engine, InputState, Tilemap};
use engine_features::*;
use serde_json::json;

fn engine() -> Engine {
    demo::builder().unwrap().build(demo::scene(), 7).unwrap()
}
fn state(run: &Engine) -> &TileAnimationState {
    run.world().get::<TileAnimationState>(demo::MAP).unwrap()
}
fn frames(run: &Engine) -> Vec<Option<u32>> {
    run.world()
        .presentation()
        .unwrap()
        .into_iter()
        .find(|entity| entity.id == demo::MAP)
        .unwrap()
        .tilemap
        .unwrap()
        .tiles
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
fn exact_boundaries_resolve_terrain_before_animation_without_source_mutation() {
    let mut run = engine();
    let authored = run.world().get::<Tilemap>(demo::MAP).unwrap().clone();
    let source = run.world().get::<LevelMap>(demo::MAP).unwrap().clone();
    let expected = [
        [0, 2, 2, 4, 7],
        [0, 3, 3, 5, 7],
        [1, 3, 3, 5, 7],
        [1, 2, 2, 5, 7],
        [1, 3, 3, 5, 7],
        [0, 3, 3, 5, 7],
    ];
    for expected in expected {
        let actual = frames(&run);
        assert_eq!(actual[4], None);
        assert_eq!(actual.into_iter().flatten().collect::<Vec<_>>(), expected);
        let sampled = sample_tile_animation(&source, state(&run).position_ticks).unwrap();
        assert_eq!(sampled[1].base_frame, Some(2)); // The authored fallback is6.
        assert_eq!(sampled[1].frame, Some(expected[1]));
        run.step(InputState::default()).unwrap();
    }
    assert_eq!(run.world().get::<Tilemap>(demo::MAP), Some(&authored));
    assert_eq!(run.world().get::<LevelMap>(demo::MAP), Some(&source));
    assert!(run.snapshot().unwrap().events.is_empty());
}

#[test]
fn controls_pause_seek_resume_and_restart_the_shared_clock() {
    let mut run = engine();
    run.advance(2, InputState::default()).unwrap();
    run.step(demo::input("pause")).unwrap();
    assert_eq!(state(&run).position_ticks, 2);
    assert!(!state(&run).playing);
    run.advance(8, InputState::default()).unwrap();
    assert_eq!(state(&run).position_ticks, 2);
    run.step(demo::input("seek")).unwrap();
    assert_eq!(state(&run).position_ticks, 2);
    assert!(!state(&run).playing);
    run.step(demo::input("play")).unwrap();
    assert_eq!(state(&run).position_ticks, 3);
    run.step(demo::input("restart")).unwrap();
    assert_eq!(state(&run).position_ticks, 1);
    assert!(state(&run).playing);
}

#[test]
fn nonloops_hold_their_endpoint_and_terminal_play_requires_explicit_restart() {
    let mut map = demo::source();
    for animation in &mut map.tileset.frame_animations {
        animation.clip.looped = false;
    }
    let mut run = demo::builder()
        .unwrap()
        .build(demo::scene_with(&map), 0)
        .unwrap();
    run.advance(20, InputState::default()).unwrap();
    assert_eq!(state(&run).position_ticks, 5);
    assert!(!state(&run).playing);
    assert_eq!(
        frames(&run),
        vec![Some(1), Some(3), Some(3), Some(5), None, Some(7)]
    );
    run.step(demo::input("play")).unwrap();
    assert_eq!(state(&run).position_ticks, 5);
    assert!(!state(&run).playing);
    run.step(demo::input("restart")).unwrap();
    assert_eq!(state(&run).position_ticks, 1);
    assert!(state(&run).playing);
}

#[test]
fn checkpoint_and_zero_delta_admission_preserve_full_continuation() {
    let report = demo::report().unwrap();
    assert_eq!(report["checkpoint_roundtrip"], true);
    assert_eq!(report["observation_read_only"], true);
    assert_eq!(report["zero_delta_preserved"], true);
}

#[test]
fn corrupted_source_and_clock_restores_are_rejected_atomically() {
    let mut run = engine();
    run.advance(8, InputState::default()).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    for (field, value) in [
        ("source_hash", json!("b".repeat(64))),
        ("position_ticks", json!(engine_core::MAX_TICK + 1)),
    ] {
        let mut invalid = checkpoint.clone();
        invalid
            .scene
            .entities
            .get_mut(demo::MAP)
            .unwrap()
            .components
            .get_mut(TILE_ANIMATION_STATE)
            .unwrap()[field] = value;
        checksum(&mut invalid);
        let before = run.snapshot().unwrap();
        assert!(run.restore(invalid).is_err());
        assert_eq!(run.snapshot().unwrap(), before);
    }
    let mut changed = checkpoint;
    changed
        .scene
        .entities
        .get_mut(demo::MAP)
        .unwrap()
        .components
        .get_mut(LEVEL_MAP)
        .unwrap()["tileset"]["frame_animations"][0]["clip"]["frames"][0]["duration_ticks"] =
        json!(4);
    checksum(&mut changed);
    assert!(run.restore(changed).is_err());
}

#[test]
fn source_drift_requires_explicit_adoption_but_painting_retains_phase_identity() {
    let mut run = engine();
    let hash = state(&run).source_hash.clone();
    let mut repainted = demo::source();
    repainted.cells[0] = Some("lamp".into());
    assert_eq!(tile_animation_source_hash(&repainted).unwrap(), hash);
    run.step(demo::input("adopt")).unwrap();
    assert_ne!(state(&run).source_hash, hash);
    assert_eq!(state(&run).position_ticks, 1);
    let error = run.step(demo::input("change")).unwrap_err();
    assert!(error.contains("source changed"), "{error}");
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}

#[test]
fn animations_sample_once_and_validate_dormant_frames_and_all_bounds() {
    let map = demo::source();
    let mut with_second = map.clone();
    with_second
        .tileset
        .frame_animations
        .push(TileFrameAnimation {
            base_frame: 1,
            clip: TileAnimationClip {
                frames: vec![
                    TileAnimationStep {
                        frame: 1,
                        duration_ticks: 1,
                    },
                    TileAnimationStep {
                        frame: 4,
                        duration_ticks: 1,
                    },
                ],
                looped: false,
            },
        });
    assert_eq!(
        sample_tile_animation(&with_second, 2).unwrap()[0].frame,
        Some(1)
    );
    let mut invalids = Vec::new();
    let mut invalid = map.clone();
    invalid
        .tileset
        .frame_animations
        .push(invalid.tileset.frame_animations[0].clone());
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations[3].clip.frames[1].frame = 8;
    assert_eq!(
        validate_level_map(&invalid).unwrap_err().path,
        "/tileset/frame_animations/3/clip/frames/1"
    );
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations[0].clip.frames.clear();
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations[0].clip.frames[0].frame = 1;
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations[0].clip.frames[0].duration_ticks = 0;
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations[0].clip.frames[0].duration_ticks = MAX_TILE_ANIMATION_TICKS;
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations[0].clip.frames = vec![
        TileAnimationStep {
            frame: 0,
            duration_ticks: 1
        };
        MAX_TILE_ANIMATION_STEPS + 1
    ];
    invalids.push(invalid);
    let mut invalid = map.clone();
    invalid.tileset.frame_animations =
        vec![invalid.tileset.frame_animations[0].clone(); MAX_TILE_ANIMATIONS + 1];
    invalids.push(invalid);
    for invalid in invalids {
        assert!(validate_level_map(&invalid).is_err());
    }
    assert!(sample_tile_animation(&map, engine_core::MAX_TICK + 1).is_err());
    let sample = sample_tile_animation(&map, engine_core::MAX_TICK).unwrap();
    assert_eq!(
        sample[0].animation.as_ref().unwrap().position_ticks,
        (engine_core::MAX_TICK % 5) as u32
    );
    assert_eq!(
        sample[0].animation.as_ref().unwrap().cycles,
        engine_core::MAX_TICK / 5
    );
}

#[test]
fn static_maps_keep_legacy_serialization_and_have_no_runtime_clock() {
    let mut map = demo::source();
    map.tileset.frame_animations.clear();
    let encoded = serde_json::to_value(&map).unwrap();
    assert!(encoded["tileset"].get("frame_animations").is_none());
    assert!(encoded.get("animation_autoplay").is_none());
    let run = demo::builder()
        .unwrap()
        .build(demo::scene_with(&map), 0)
        .unwrap();
    assert!(run.world().get::<TileAnimationState>(demo::MAP).is_none());
    assert_eq!(
        frames(&run),
        vec![Some(0), Some(2), Some(2), Some(4), None, Some(7)]
    );
}

#[test]
fn solid_map_preview_is_detached_bounded_and_preserves_authored_ownership() {
    let mut map = demo::source();
    map.animation_autoplay = false;
    map.tileset.tiles.get_mut("water").unwrap().solid = true;
    let scene = demo::scene_with(&map);
    let before = scene.clone();
    let preview = preview_tile_animation(&scene, demo::MAP, 2).unwrap();
    assert_eq!(scene, before);
    let components = &preview.scene.entities[demo::MAP].components;
    assert_eq!(components.len(), 2);
    assert!(components.contains_key("engine.tilemap@1"));
    assert!(!components.contains_key(LEVEL_MAP));
    assert!(!components.contains_key("engine.tile_collider2d@1"));
    assert_eq!(preview.cells[0].frame, Some(1));
    let entity = preview
        .presentation
        .iter()
        .find(|entity| entity.id == demo::MAP)
        .unwrap();
    assert_eq!(entity.translation, [2., 3., 0.]);
    assert_eq!(entity.tilemap.as_ref().unwrap().tiles[0], Some(1));
    assert!(preview_tile_animation(&scene, demo::MAP, 601).is_err());
    assert!(
        scene.entities[demo::MAP]
            .components
            .contains_key("engine.tile_collider2d@1")
    );
}

#[test]
fn late_spawn_and_paused_initial_admission_have_defined_clocks() {
    fn spawn(
        world: &mut engine_core::EngineWorld,
        _: &engine_core::TickContext,
    ) -> Result<(), String> {
        if world.get::<LevelMap>(demo::MAP).is_none() {
            let mut map = demo::source();
            map.animation_autoplay = false;
            world.spawn(
                demo::MAP,
                demo::scene_with(&map).entities.remove(demo::MAP).unwrap(),
            )?;
        }
        Ok(())
    }
    let mut source = demo::scene();
    source.entities.remove(demo::MAP);
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("tile_fixture.late_spawn")
                .after("features.tile_animation"),
            spawn,
        )
        .unwrap();
    let mut run = builder.build(source, 0).unwrap();
    run.step(InputState::default()).unwrap();
    assert!(run.world().get::<TileAnimationState>(demo::MAP).is_none());
    let checkpoint = run.checkpoint().unwrap();
    assert_eq!(frames(&run)[0], Some(0));
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).position_ticks, 0);
    assert!(!state(&run).playing);
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}

fn literal_integer(value: i64) -> serde_json::Value {
    json!({"kind":"literal","value":{"type":"integer","value":value}})
}
fn tile_call(name: &str, arguments: serde_json::Value) -> serde_json::Value {
    json!({"capability":name,"target":"map","arguments":arguments})
}
fn with_behavior(map: &LevelMap, behavior: serde_json::Value) -> engine_model::Scene {
    let mut scene = demo::scene_with(map);
    scene
        .entities
        .get_mut(demo::ANCHOR)
        .unwrap()
        .components
        .insert(BEHAVIOR.into(), behavior);
    scene
}
fn behavior_builder() -> engine_core::EngineBuilder {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
}

#[test]
fn bound_behavior_controls_run_before_sampling_and_keep_exact_continuation() {
    let behavior = json!({"initial":"paused","bindings":[{"name":"map","entity_id":demo::MAP}],"states":[
        {"name":"paused","enter":[tile_call("tiles.pause",json!({}))],"transitions":[{"to":"seek","trigger":{"kind":"after","ticks":literal_integer(1)}}]},
        {"name":"seek","enter":[tile_call("tiles.seek",json!({"position_ticks":literal_integer(2)}))],"transitions":[{"to":"play","trigger":{"kind":"always"}}]},
        {"name":"play","enter":[tile_call("tiles.play",json!({}))],"transitions":[{"to":"restart","trigger":{"kind":"always"}}]},
        {"name":"restart","enter":[tile_call("tiles.restart",json!({}))],"transitions":[{"to":"done","trigger":{"kind":"always"}}]},
        {"name":"done","enter":[tile_call("tiles.pause",json!({}))]}
    ]});
    let mut run = behavior_builder()
        .build(with_behavior(&demo::source(), behavior), 0)
        .unwrap();
    for (position, playing) in [(0, false), (2, false)] {
        run.step(InputState::default()).unwrap();
        assert_eq!(
            (state(&run).position_ticks, state(&run).playing),
            (position, playing)
        );
    }
    let checkpoint = run.checkpoint().unwrap();
    for (position, playing) in [(3, true), (1, true), (1, false)] {
        run.step(InputState::default()).unwrap();
        assert_eq!(
            (state(&run).position_ticks, state(&run).playing),
            (position, playing)
        );
    }
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint).unwrap();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}

#[test]
fn behavior_validation_rejects_static_targets_and_out_of_range_literal_or_parameter_seeks() {
    let mut map = demo::source();
    for animation in &mut map.tileset.frame_animations {
        animation.clip.looped = false;
    }
    for ticks in [-1, 6, engine_core::MAX_TICK as i64 + 1] {
        let behavior = json!({"initial":"idle","bindings":[{"name":"map","entity_id":demo::MAP}],"states":[
            {"name":"idle","enter":[tile_call("tiles.seek",json!({"position_ticks":literal_integer(ticks)}))]}
        ]});
        assert!(
            behavior_builder()
                .build(with_behavior(&map, behavior), 0)
                .is_err()
        );
    }
    let behavior = json!({"initial":"idle","parameters":{"seek":{"type":"integer","value":2}},"bindings":[{"name":"map","entity_id":demo::MAP}],"states":[
        {"name":"idle","enter":[tile_call("tiles.seek",json!({"position_ticks":{"kind":"parameter","name":"seek"}}))]}
    ]});
    let run = behavior_builder()
        .build(with_behavior(&map, behavior.clone()), 0)
        .unwrap();
    let before = run.snapshot().unwrap();
    assert!(
        run.edited_candidate(|world| set_behavior_parameter(
            world,
            demo::ANCHOR,
            "seek",
            BehaviorValue::Integer(6)
        ))
        .is_err()
    );
    assert_eq!(run.snapshot().unwrap(), before);
    map.tileset.frame_animations.clear();
    assert!(
        behavior_builder()
            .build(with_behavior(&map, behavior), 0)
            .is_err()
    );
}
