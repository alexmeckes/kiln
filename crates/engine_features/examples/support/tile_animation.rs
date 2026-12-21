#![allow(dead_code)]
use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MAP: &str = "a7000000-0000-4000-8000-000000000001";
pub const ANCHOR: &str = "a7000000-0000-4000-8000-000000000002";

pub fn source() -> LevelMap {
    let terrain_frames: BTreeMap<String, u32> = (0..16).map(|mask| (mask.to_string(), 2)).collect();
    serde_json::from_value(json!({
        "tileset":{"texture":"a".repeat(64),"atlas_columns":8,"atlas_rows":1,
            "tiles":{
                "water":{"frame":0,"tags":["water"]},
                "shore":{"frame":6,"tags":["water"],"terrain":{"group":"water","mode":"cardinal","frames":terrain_frames}},
                "lamp":{"frame":4},"stone":{"frame":7}
            },
            "frame_animations":[
                {"base_frame":0,"clip":{"looped":true,"frames":[{"frame":0,"duration_ticks":2},{"frame":1,"duration_ticks":3}]}},
                {"base_frame":2,"clip":{"looped":true,"frames":[{"frame":2,"duration_ticks":1},{"frame":3,"duration_ticks":2}]}},
                {"base_frame":4,"clip":{"frames":[{"frame":4,"duration_ticks":1},{"frame":5,"duration_ticks":2}]}},
                {"base_frame":6,"clip":{"frames":[{"frame":6,"duration_ticks":1},{"frame":7,"duration_ticks":1}]}}
            ]
        },
        "size":[6,1],"cell_size":[1,1],"cells":["water","shore","shore","lamp",null,"stone"]
    })).unwrap()
}

pub fn scene_with(source: &LevelMap) -> Scene {
    let mut components = level_map_components(source).unwrap();
    components.insert(
        "engine.transform3d@1".into(),
        serde_json::to_value(Transform::default()).unwrap(),
    );
    Scene {
        schema_version: 1,
        id: "a7000000-0000-4000-8000-000000000000".into(),
        label: "Animated tile fixture".into(),
        entities: BTreeMap::from([
            (
                MAP.into(),
                EntityDef {
                    label: "Map".into(),
                    parent: Some(ANCHOR.into()),
                    components,
                },
            ),
            (
                ANCHOR.into(),
                EntityDef {
                    label: "Anchor".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform {
                            translation: [2., 3., 0.],
                            ..Default::default()
                        })
                        .unwrap(),
                    )]),
                },
            ),
        ]),
    }
}

pub fn scene() -> Scene {
    scene_with(&source())
}

pub fn input(action: &str) -> InputState {
    InputState {
        actions: BTreeMap::from([(action.into(), 1.)]),
        messages: Vec::new(),
    }
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.input.action("pause") > 0. {
        tile_animation_pause(world, MAP)?;
    }
    if context.input.action("play") > 0. {
        tile_animation_play(world, MAP)?;
    }
    if context.input.action("restart") > 0. {
        tile_animation_restart(world, MAP)?;
    }
    if context.input.action("seek") > 0. {
        tile_animation_seek(world, MAP, 2)?;
    }
    if context.input.action("change") > 0. {
        world
            .get_mut::<LevelMap>(MAP)
            .unwrap()
            .tileset
            .frame_animations[0]
            .clip
            .frames[0]
            .duration_ticks += 1;
    }
    if context.input.action("adopt") > 0. {
        world
            .get_mut::<LevelMap>(MAP)
            .unwrap()
            .tileset
            .frame_animations[0]
            .clip
            .frames[0]
            .duration_ticks += 1;
        tile_animation_restart(world, MAP)?;
    }
    Ok(())
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    for action in ["pause", "play", "restart", "seek", "change", "adopt"] {
        builder.register_action(action, "Tile fixture control", 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("tile_fixture.controls").before("features.tile_animation"),
        controls,
    )?;
    Ok(builder)
}

/// Browser acceptance consumes Rust-derived source/projection and exact samples;
/// JavaScript supplies only atlas pixels and the matching texture identity.
pub fn browser_fixture() -> Result<Value, String> {
    let mut map = source();
    map.tileset.tiles.get_mut("water").unwrap().solid = true;
    let cases = [0, 1, 2, 3, 4, 5, 8, 11, 32]
        .into_iter()
        .map(|ticks| Ok(json!({"ticks":ticks,"cells":sample_tile_animation(&map,ticks)?})))
        .collect::<Result<Vec<Value>, String>>()?;
    Ok(json!({"scene":scene_with(&map),"entity":MAP,"cases":cases}))
}

pub fn report() -> Result<Value, String> {
    let original = scene();
    let mut run = builder()?.build(original.clone(), 7)?;
    let mut frames = Vec::new();
    for action in [
        "", "", "pause", "seek", "", "play", "", "restart", "", "", "",
    ] {
        frames.push(json!({"snapshot":run.snapshot()?,"presentation":run.world().presentation()?,
            "cells":sample_tile_animation(run.world().get::<LevelMap>(MAP).unwrap(),run.world().get::<TileAnimationState>(MAP).unwrap().position_ticks)?}));
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            input(action)
        })?;
    }
    let checkpoint = run.checkpoint()?;
    let before = run.snapshot()?;
    for _ in 0..4 {
        run.world().presentation()?;
    }
    if run.snapshot()? != before {
        return Err("Tile observation mutated authoritative state".into());
    }
    run.advance(31, InputState::default())?;
    let continued = json!({"snapshot":run.snapshot()?,"presentation":run.world().presentation()?});
    let decoded =
        serde_json::from_value(serde_json::to_value(&checkpoint).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    run.restore(decoded)?;
    run.advance(31, InputState::default())?;
    if continued != json!({"snapshot":run.snapshot()?,"presentation":run.world().presentation()?}) {
        return Err("Tile checkpoint continuation changed".into());
    }
    run.step(input("pause"))?;
    let paused_checkpoint = run.checkpoint()?;
    run.advance(5, InputState::default())?;
    let paused = run.snapshot()?;
    run.restore(paused_checkpoint.clone())?;
    run.advance(5, InputState::default())?;
    if paused != run.snapshot()? {
        return Err("Paused tile checkpoint continuation changed".into());
    }
    let retained = run.edited_candidate(|_| Ok(()))?;
    if retained.snapshot()? != run.snapshot()? {
        return Err("Zero-delta admission changed tile state".into());
    }
    let preview = preview_tile_animation(&original, MAP, 7)?;
    Ok(
        json!({"catalog":run.catalog(),"frames":frames,"checkpoint":checkpoint,"continued":continued,
        "paused_checkpoint":paused_checkpoint,"paused":paused,"preview":preview,
        "checkpoint_roundtrip":true,"observation_read_only":true,"zero_delta_preserved":true,"browser_fixture":browser_fixture()?}),
    )
}
