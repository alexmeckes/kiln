use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_features::*;
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const ENTITY: &str = "70000000-0000-4000-8000-000000000001";
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DemoStats {
    pub score: u32,
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.input.action("pause") > 0. {
        pause_animation(world, ENTITY)?;
        pause_audio(world, ENTITY)?;
    }
    if context.input.action("seek") > 0. {
        seek_animation(world, ENTITY, 4)?;
        seek_audio(world, ENTITY, 4)?;
    }
    if context.input.action("play") > 0. {
        play_animation(world, ENTITY)?;
        play_audio(world, ENTITY)?;
    }
    if context.input.action("score") > 0. {
        world.resource_mut::<DemoStats>().unwrap().score += 1;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    builder_with_animation(false)
}

pub fn builder_with_animation(focused: bool) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    for action in ["pause", "seek", "play", "score"] {
        builder.register_action(action, "Feature demo control", 0., 1.)?;
    }
    builder.register_resource("demo.stats@1", DemoStats { score: 0 }, |s| {
        if s.score <= 10000 {
            Ok(())
        } else {
            Err("score limit".into())
        }
    })?;
    builder.add_system(
        SystemDescriptor::new("demo.controls")
            .before("features.animation")
            .before("features.audio")
            .before("features.ui"),
        controls,
    )?;
    if focused {
        builder.add_plugin(AnimationPlugin)?;
        builder.add_plugin(AudioPlugin)?;
        builder.add_plugin(UiPlugin)?;
        builder.add_plugin(InputPlugin)?;
    } else {
        builder.add_plugin(FeaturesPlugin)?;
    }
    Ok(builder)
}
pub fn scene(builder: &EngineBuilder, looped: bool) -> Result<Scene, String> {
    let source = json!({"schema_version":1,"id":"70000000-0000-4000-8000-000000000000","label":"Reusable features","entities":{ENTITY:{"label":"Animated panel","parent":null,"components":{
        "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
        "engine.shape@1":{"kind":"box","color":[1,1,1]},
        "engine.material@1":{"color":[0,0,0],"roughness":0,"metallic":0},
        ANIMATION:{"duration_ticks":6,"looped":looped,"autoplay":true,"tracks":[
            {"property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":6,"value":[6,0,0]}]},
            {"property":"rotation","keys":[{"tick":0,"value":[0,0,0,1]},{"tick":6,"value":[0,1,0,0]}]},
            {"property":"scale","keys":[{"tick":0,"value":[1,1,1]},{"tick":6,"value":[2,2,2]}]},
            {"property":"color","keys":[{"tick":0,"value":[0,0,0]},{"tick":6,"value":[1,1,1]}]},
            {"property":"roughness","keys":[{"tick":0,"value":[0]},{"tick":6,"value":[1]}]},
            {"property":"metallic","keys":[{"tick":0,"value":[0]},{"tick":6,"value":[1]}]}
        ],"markers":[{"tick":3,"name":"middle"},{"tick":6,"name":"end"}]},
        AUDIO_SOURCE:{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","gain":0.5,"looped":looped,"autoplay":true,"duration_ticks":6},
        UI:{"kind":"button","text":"Score","action":"score","binding":{"resource":"demo.stats@1","pointer":"/score","format":"Score: {value}"}},
        INPUT_MAP:{"bindings":[{"kind":"keyboard","code":"Space","action":"score","value":1}]}
    }}}});
    Scene::from_json_with_registry(&source.to_string(), builder.model_registry())
        .map_err(|e| serde_json::to_string(&e).unwrap())
}
pub fn input(action: &str) -> InputState {
    InputState {
        actions: std::collections::BTreeMap::from([(action.into(), 1.)]),
        messages: Vec::new(),
    }
}
