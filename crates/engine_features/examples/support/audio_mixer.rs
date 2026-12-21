#![allow(dead_code)]
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
pub const MIXER: &str = "a0d20000-0000-4000-8000-000000000001";
pub fn source() -> AudioMixer {
    serde_json::from_value(json!({
        "seed":917,"voice_limit":4,
        "buses":{"master":{},"music":{"parent":"master","gain":0.8},"sfx":{"parent":"master"},"ui":{"parent":"sfx","gain":0.75}},
        "cues":{
            "bed":{"bus":"music","looped":true,"variants":[{"asset":"a".repeat(64),"duration_ticks":12}]},
            "drums":{"bus":"music","looped":true,"variants":[{"asset":"b".repeat(64),"duration_ticks":12}]},
            "ping":{"bus":"sfx","cooldown_ticks":2,"concurrency":2,"gain":[0.5,1.5],"variants":[{"asset":"c".repeat(64),"duration_ticks":8,"weight":2},{"asset":"d".repeat(64),"duration_ticks":12}]},
            "low":{"bus":"ui","concurrency":1,"variants":[{"asset":"e".repeat(64),"duration_ticks":6}]},
            "high":{"bus":"sfx","priority":10,"variants":[{"asset":"f".repeat(64),"duration_ticks":4}]},
            "spatial":{"bus":"sfx","priority":20,"spatial":{"min_distance":1,"max_distance":9},"variants":[{"asset":"0".repeat(64),"duration_ticks":5}]}
        },
        "ducks":[{"source_bus":"sfx","target_bus":"music","gain":0.25,"attack_ticks":2,"release_ticks":4}],
        "music":{"layers":{"bed":{"cue":"bed"},"drums":{"cue":"drums"}},"states":{"explore":{"bed":1},"combat":{"bed":0.5,"drums":1}},"initial_state":"explore"}
    })).unwrap()
}
pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "a0d20000-0000-4000-8000-000000000000".into(),
        label: "Audio fixture".into(),
        entities: BTreeMap::from([(
            MIXER.into(),
            EntityDef {
                label: "Mixer".into(),
                parent: None,
                components: BTreeMap::from([(
                    AUDIO_MIXER.into(),
                    serde_json::to_value(source()).unwrap(),
                )]),
            },
        )]),
    }
}
pub fn input(action: &str) -> InputState {
    InputState {
        actions: BTreeMap::from([(action.into(), 1.)]),
        messages: Vec::new(),
    }
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for cue in ["ping", "low", "high", "spatial"] {
        if context.input.action(cue) > 0. {
            play_cue(
                world,
                MIXER,
                cue,
                AudioPlayOptions {
                    position: (cue == "spatial").then_some([3., 0., 0.]),
                    ..Default::default()
                },
            )?;
        }
    }
    if context.input.action("combat") > 0. {
        set_music_state(world, MIXER, "combat", 6, 4)?;
    }
    if context.input.action("explore") > 0. {
        set_music_state(world, MIXER, "explore", 6, 4)?;
    }
    if context.input.action("fade") > 0. {
        set_audio_bus(world, MIXER, "master", 0.25, 4)?;
    }
    if context.input.action("solo") > 0. {
        set_audio_bus_flags(world, MIXER, "ui", false, true)?;
    }
    if context.input.action("pause") > 0. {
        set_audio_mixer_paused(world, MIXER, true)?;
    }
    if context.input.action("resume") > 0. {
        set_audio_mixer_paused(world, MIXER, false)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    builder_with_audio(false)
}
pub fn builder_with_audio(focused: bool) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    if focused {
        b.add_plugin(AudioPlugin)?;
    } else {
        b.add_plugin(FeaturesPlugin)?;
    }
    for action in [
        "ping", "low", "high", "spatial", "combat", "explore", "fade", "solo", "pause", "resume",
    ] {
        b.register_action(action, "Audio fixture", 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("audio_fixture.controls").before("features.audio_mixer"),
        controls,
    )?;
    Ok(b)
}
