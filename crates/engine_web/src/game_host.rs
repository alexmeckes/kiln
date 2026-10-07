//! A device-facing projection. Complete authoring/state/checkpoint observations
//! remain separate; browser UI/audio/input never need to copy a rig's clip data.
use engine_core::{Engine, GameEvent, RenderEntity};
use engine_features::{
    AUDIO_SOURCE, AUDIO_STATE, AudioSource, AudioState, INPUT_MAP, InputMap, UI, UI_CONTROL,
    UI_LAYOUT, UI_STATE, UiControl, UiElement, UiLayout, UiState,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(crate) struct GameHostState<'a> {
    tick: u64,
    scene: GameHostScene,
    entities: Vec<RenderEntity>,
    events: &'a [GameEvent],
}

/// This is a projection for GameHost, not an authored Scene or save format.
#[derive(Serialize)]
struct GameHostScene {
    entities: BTreeMap<String, GameHostEntity>,
}
#[derive(Serialize)]
struct GameHostEntity {
    components: BTreeMap<&'static str, Value>,
}

pub(crate) fn observe(engine: &Engine) -> Result<GameHostState<'_>, String> {
    let world = engine.world();
    let mut entities = BTreeMap::new();
    for id in world.ids() {
        let mut components = BTreeMap::new();
        insert(&mut components, INPUT_MAP, world.get::<InputMap>(&id))?;
        insert(&mut components, UI, world.get::<UiElement>(&id))?;
        insert(&mut components, UI_STATE, world.get::<UiState>(&id))?;
        insert(&mut components, UI_LAYOUT, world.get::<UiLayout>(&id))?;
        insert(&mut components, UI_CONTROL, world.get::<UiControl>(&id))?;
        insert(&mut components, AUDIO_SOURCE, world.get::<AudioSource>(&id))?;
        insert(&mut components, AUDIO_STATE, world.get::<AudioState>(&id))?;
        if !components.is_empty() {
            entities.insert(id, GameHostEntity { components });
        }
    }
    Ok(GameHostState {
        tick: engine.tick(),
        scene: GameHostScene { entities },
        entities: engine.presentation(),
        events: world.events(),
    })
}
fn insert<T: Serialize>(
    components: &mut BTreeMap<&'static str, Value>,
    name: &'static str,
    value: Option<&T>,
) -> Result<(), String> {
    if let Some(value) = value {
        components.insert(
            name,
            serde_json::to_value(value).map_err(|error| error.to_string())?,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
    use engine_features::FeaturesTypesPlugin;
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    const ID: &str = "50000000-0000-4000-8000-000000000001";

    fn device_lifecycle(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
        match context.tick {
            0 => world.spawn(
                ID,
                EntityDef {
                    label: "Late device components".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (INPUT_MAP.into(), json!({"bindings":[]})),
                        (UI.into(), json!({"text":"Initial", "font_size":13.5})),
                        (
                            UI_STATE.into(),
                            json!({"text":"Live value", "visible":false}),
                        ),
                        (
                            AUDIO_SOURCE.into(),
                            json!({"asset":"a".repeat(64),"gain":0.3}),
                        ),
                        (
                            AUDIO_STATE.into(),
                            json!({"playing":true,"position_ticks":7,"generation":2}),
                        ),
                    ]),
                },
            )?,
            1 => world.get_mut::<UiState>(ID).unwrap().text = "Changed".into(),
            2 => {
                world.despawn(ID)?;
            }
            _ => (),
        }
        Ok(())
    }

    #[test]
    fn host_projection_matches_live_device_components_without_changing_complete_state() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesTypesPlugin).unwrap();
        builder
            .add_system(SystemDescriptor::new("test.devices"), device_lifecycle)
            .unwrap();
        let scene = Scene::from_json_with_registry(&json!({
            "schema_version":1,"id":"50000000-0000-4000-8000-000000000000",
            "label":"Host observation","entities":{
                "50000000-0000-4000-8000-000000000002":{
                    "label":"Unrelated geometry", "parent":null,"components":{
                        "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}
                    }
                }
            }
        }).to_string(), builder.model_registry()).unwrap();
        let mut engine = builder.build(scene, 17).unwrap();
        engine.step(InputState::default()).unwrap();
        let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
        let full_scene = engine.world().scene().unwrap();
        let view = serde_json::to_value(observe(&engine).unwrap()).unwrap();
        assert_eq!(view["scene"]["entities"].as_object().unwrap().len(), 1);
        assert_eq!(
            view["scene"]["entities"][ID]["components"],
            serde_json::to_value(&full_scene.entities[ID].components).unwrap()
        );
        assert_eq!(
            view["entities"],
            serde_json::to_value(engine.presentation()).unwrap()
        );
        assert_eq!(
            view["events"],
            serde_json::to_value(engine.world().events()).unwrap()
        );
        assert_eq!(view["tick"], before["tick"]);
        assert_eq!(
            before,
            serde_json::to_value(engine.snapshot().unwrap()).unwrap()
        );
        assert!(
            full_scene.entities.len() > 1,
            "Complete scene retains unrelated entities"
        );
        engine.step(InputState::default()).unwrap();
        let view = serde_json::to_value(observe(&engine).unwrap()).unwrap();
        assert_eq!(
            view["scene"]["entities"][ID]["components"][UI_STATE]["text"],
            "Changed"
        );
        engine.step(InputState::default()).unwrap();
        let view = serde_json::to_value(observe(&engine).unwrap()).unwrap();
        assert!(view["scene"]["entities"].as_object().unwrap().is_empty());
    }
}
