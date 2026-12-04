//! A device-facing projection. Complete authoring/state/checkpoint observations
//! remain separate; browser UI/audio/input never need to copy a rig's clip data.
use engine_core::{Engine, GameEvent, RenderEntity};
use engine_features::{
    AudioMixFrame, AudioSource, AudioState, InputMap, UiControl, UiElement, UiLayout, UiState,
    UiWidget, extract_audio_mix,
};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(crate) struct GameHostState<'a> {
    tick: u64,
    scene: GameHostScene<'a>,
    entities: &'a [RenderEntity],
    events: &'a [GameEvent],
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_mix: Option<AudioMixFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_mix_error: Option<String>,
}

#[derive(Serialize)]
struct AudioSourcePose<'a> {
    id: &'a str,
    translation: [f32; 3],
}

/// Slim player host projection: preserves tick, device scene, events and audio mix,
/// while omitting non-audio render entities so 60 FPS polling never serializes
/// tilemaps, terrain grids, bone palettes or materials.
#[derive(Serialize)]
pub(crate) struct PlayerHostState<'a> {
    tick: u64,
    scene: GameHostScene<'a>,
    entities: Vec<AudioSourcePose<'a>>,
    events: &'a [GameEvent],
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_mix: Option<AudioMixFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_mix_error: Option<String>,
}

/// This is a projection for GameHost, not an authored Scene or save format.
#[derive(Serialize)]
struct GameHostScene<'a> {
    entities: BTreeMap<String, GameHostEntity<'a>>,
}
#[derive(Serialize)]
struct GameHostEntity<'a> {
    components: DeviceComponents<'a>,
}

/// Borrow typed device data until the single wire-value projection. Building an
/// intermediate JSON value for each component would copy those values again
/// when the outer host report normalizes f32 values for JavaScript transport.
#[derive(Serialize)]
struct DeviceComponents<'a> {
    #[serde(rename = "engine.ui_grid@1", skip_serializing_if = "Option::is_none")]
    ui_grid: Option<&'a engine_features::UiGrid>,
    #[serde(rename = "engine.input_map@1", skip_serializing_if = "Option::is_none")]
    input_map: Option<&'a InputMap>,
    #[serde(rename = "engine.ui@1", skip_serializing_if = "Option::is_none")]
    ui: Option<&'a UiElement>,
    #[serde(rename = "engine.ui_state@1", skip_serializing_if = "Option::is_none")]
    ui_state: Option<&'a UiState>,
    #[serde(rename = "engine.ui_layout@1", skip_serializing_if = "Option::is_none")]
    ui_layout: Option<&'a UiLayout>,
    #[serde(
        rename = "engine.ui_control@1",
        skip_serializing_if = "Option::is_none"
    )]
    ui_control: Option<&'a UiControl>,
    #[serde(rename = "engine.ui_widget@1", skip_serializing_if = "Option::is_none")]
    ui_widget: Option<&'a UiWidget>,
    #[serde(
        rename = "engine.audio_source@1",
        skip_serializing_if = "Option::is_none"
    )]
    audio_source: Option<&'a AudioSource>,
    #[serde(
        rename = "engine.audio_state@1",
        skip_serializing_if = "Option::is_none"
    )]
    audio_state: Option<&'a AudioState>,
}
impl DeviceComponents<'_> {
    fn is_empty(&self) -> bool {
        self.ui_grid.is_none()
            && self.input_map.is_none()
            && self.ui.is_none()
            && self.ui_state.is_none()
            && self.ui_layout.is_none()
            && self.ui_control.is_none()
            && self.ui_widget.is_none()
            && self.audio_source.is_none()
            && self.audio_state.is_none()
    }
}

fn observe_device(
    engine: &Engine,
) -> (
    GameHostScene<'_>,
    Option<AudioMixFrame>,
    Option<String>,
    bool,
) {
    let world = engine.world();
    let mut entities = BTreeMap::new();
    let mut has_audio_source = false;
    for id in world.ids() {
        let components = DeviceComponents {
            ui_grid: world.get::<engine_features::UiGrid>(&id),
            input_map: world.get::<InputMap>(&id),
            ui: world.get::<UiElement>(&id),
            ui_state: world.get::<UiState>(&id),
            ui_layout: world.get::<UiLayout>(&id),
            ui_control: world.get::<UiControl>(&id),
            ui_widget: world.get::<UiWidget>(&id),
            audio_source: world
                .is_entity_active(&id)
                .then(|| world.get::<AudioSource>(&id))
                .flatten(),
            audio_state: world
                .is_entity_active(&id)
                .then(|| world.get::<AudioState>(&id))
                .flatten(),
        };
        if components.audio_source.is_some() {
            has_audio_source = true;
        }
        if !components.is_empty() {
            entities.insert(id, GameHostEntity { components });
        }
    }
    // Projection errors remain visible to the device observer. Trusted game code
    // may have changed a mixer after its system; never silently hide that fault.
    let (audio_mix, audio_mix_error) = match extract_audio_mix(world) {
        Ok(frame) => (frame, None),
        Err(error) => (None, Some(error)),
    };
    (
        GameHostScene { entities },
        audio_mix,
        audio_mix_error,
        has_audio_source,
    )
}

pub(crate) fn observe(engine: &Engine) -> GameHostState<'_> {
    let (scene, audio_mix, audio_mix_error, _) = observe_device(engine);
    GameHostState {
        audio_mix,
        audio_mix_error,
        tick: engine.tick(),
        scene,
        // This observation is serialized before the immutable engine borrow ends.
        // Preserve every presentation field without cloning skin palettes first.
        entities: engine.presentation_ref(),
        events: engine.world().events(),
    }
}

pub(crate) fn observe_player(engine: &Engine) -> PlayerHostState<'_> {
    let (scene, audio_mix, audio_mix_error, has_audio_source) = observe_device(engine);
    let entities = if has_audio_source {
        engine
            .presentation_ref()
            .iter()
            .filter(|entity| {
                scene
                    .entities
                    .get(entity.id.as_str())
                    .is_some_and(|entry| entry.components.audio_source.is_some())
            })
            .map(|entity| AudioSourcePose {
                id: entity.id.as_str(),
                translation: entity.translation,
            })
            .collect()
    } else {
        Vec::new()
    };
    PlayerHostState {
        audio_mix,
        audio_mix_error,
        tick: engine.tick(),
        scene,
        entities,
        events: engine.world().events(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
    use engine_features::FeaturesTypesPlugin;
    use engine_features::{
        AUDIO_SOURCE, AUDIO_STATE, INPUT_MAP, UI, UI_CONTROL, UI_LAYOUT, UI_STATE,
    };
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
                            UI_LAYOUT.into(),
                            json!({"width":{"kind":"percent","value":31.3}}),
                        ),
                        (
                            UI_CONTROL.into(),
                            json!({"kind":"hold","action":"test.hold","value":0.37}),
                        ),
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
            .register_action("test.hold", "Test virtual control", -1.0, 1.0)
            .unwrap();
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
        let view = serde_json::to_value(observe(&engine)).unwrap();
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
        let view = serde_json::to_value(observe(&engine)).unwrap();
        assert_eq!(
            view["scene"]["entities"][ID]["components"][UI_STATE]["text"],
            "Changed"
        );
        engine.step(InputState::default()).unwrap();
        let view = serde_json::to_value(observe(&engine)).unwrap();
        assert!(view["scene"]["entities"].as_object().unwrap().is_empty());
    }
    #[test]
    fn inactive_source_retains_saved_transport_but_leaves_device_projection() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesTypesPlugin).unwrap();
        builder
            .add_plugin(engine_core::activation::ActivationPlugin)
            .unwrap();
        builder
            .register_action("test.hold", "Test virtual control", -1.0, 1.0)
            .unwrap();
        let mut scene = mixer_scene();
        scene.entities.clear();
        let mut engine = builder.build(scene, 17).unwrap();
        engine = engine
            .edited_candidate(|world| {
                device_lifecycle(
                    world,
                    &TickContext {
                        tick: 0,
                        dt: 0.,
                        input: InputState::default(),
                    },
                )?;
                world.set_entity_active(ID, false)
            })
            .unwrap();
        let saved = engine.checkpoint().unwrap();
        let view = serde_json::to_value(observe(&engine)).unwrap();
        assert!(
            view["scene"]["entities"][ID]["components"]
                .get(AUDIO_SOURCE)
                .is_none()
        );
        assert!(
            view["scene"]["entities"][ID]["components"]
                .get(AUDIO_STATE)
                .is_none()
        );
        assert_eq!(
            engine.world().get::<AudioState>(ID).unwrap().position_ticks,
            7
        );
        assert_eq!(saved, engine.checkpoint().unwrap());
        engine = engine
            .edited_candidate(|world| world.set_entity_active(ID, true))
            .unwrap();
        let resumed = serde_json::to_value(observe(&engine)).unwrap();
        assert_eq!(
            resumed["scene"]["entities"][ID]["components"][AUDIO_STATE]["position_ticks"],
            7
        );
    }

    fn mixer_scene() -> Scene {
        serde_json::from_value(json!({
            "schema_version":1,"id":"50000000-0000-4000-8000-000000000000",
            "label":"Mixer projection","entities":{
                ID:{"label":"Mixer","parent":null,"components":{
                    "engine.audio_mixer@1":{
                        "buses":{"master":{},"music":{"parent":"master","gain":0.3}},
                        "cues":{"bed":{"bus":"music","looped":true,"variants":[{"asset":"a".repeat(64),"duration_ticks":120}]}},
                        "music":{"layers":{"bed":{"cue":"bed"}},"states":{"explore":{"bed":1}},"initial_state":"explore"}
                    }
                }}
            }
        })).unwrap()
    }

    #[test]
    fn mixer_projection_contains_resolved_intent_without_source_or_receipts() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        let mut engine = builder.build(mixer_scene(), 17).unwrap();
        engine.step(InputState::default()).unwrap();
        let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
        let view = serde_json::to_value(observe(&engine)).unwrap();
        assert_eq!(
            view["audio_mix"],
            serde_json::to_value(extract_audio_mix(engine.world()).unwrap()).unwrap()
        );
        assert_eq!(view["audio_mix"]["voices"][0]["position_ticks"], 1);
        assert_eq!(view["audio_mix"]["voices"][0]["asset"], "a".repeat(64));
        assert!(view["scene"]["entities"].as_object().unwrap().is_empty());
        assert!(view.get("audio_mix_error").is_none());
        assert_eq!(
            before,
            serde_json::to_value(engine.snapshot().unwrap()).unwrap()
        );
    }

    #[test]
    fn invalid_mixer_projection_reports_a_device_error_instead_of_disappearing() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesTypesPlugin).unwrap();
        let engine = builder.build(mixer_scene(), 17).unwrap();
        let view = serde_json::to_value(observe(&engine)).unwrap();
        assert!(view.get("audio_mix").is_none());
        assert!(view["audio_mix_error"].as_str().is_some());
    }

    #[test]
    fn player_host_projection_omits_non_audio_entities_and_preserves_audio_poses() {
        const AUDIO_ID: &str = "50000000-0000-4000-8000-000000000011";
        const INACTIVE_AUDIO_ID: &str = "50000000-0000-4000-8000-000000000012";
        const PROP_ID: &str = "50000000-0000-4000-8000-000000000013";
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesTypesPlugin).unwrap();
        builder
            .add_plugin(engine_core::activation::ActivationPlugin)
            .unwrap();
        let scene = Scene::from_json_with_registry(
            &json!({
                "schema_version": 1,
                "id": "50000000-0000-4000-8000-000000000000",
                "label": "Slim player host test",
                "entities": {
                    AUDIO_ID: {
                        "label": "Active speaker",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {"translation": [3.5, -1.25, 7.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                            "engine.presentation@1": {"role": "decoration", "active": true},
                            "engine.shape@1": {"kind": "box", "color": [0.2, 0.4, 0.6]},
                            AUDIO_SOURCE: {"asset": "a".repeat(64), "gain": 0.5, "spatial": true},
                            AUDIO_STATE: {"playing": true, "position_ticks": 3, "generation": 1}
                        }
                    },
                    INACTIVE_AUDIO_ID: {
                        "label": "Inactive speaker",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {"translation": [9.0, 2.0, -4.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                            "engine.presentation@1": {"role": "decoration", "active": true},
                            AUDIO_SOURCE: {"asset": "b".repeat(64), "gain": 0.5, "spatial": true},
                            AUDIO_STATE: {"playing": true, "position_ticks": 1, "generation": 1}
                        }
                    },
                    PROP_ID: {
                        "label": "Non-audio prop",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {"translation": [1.0, 2.0, 3.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                            "engine.presentation@1": {"role": "decoration", "active": true},
                            "engine.shape@1": {"kind": "box", "color": [0.8, 0.3, 0.1]},
                            UI: {"text": "HUD", "font_size": 14.0}
                        }
                    }
                }
            })
            .to_string(),
            builder.model_registry(),
        )
        .unwrap();
        let mut engine = builder.build(scene, 17).unwrap();
        engine = engine
            .edited_candidate(|world| world.set_entity_active(INACTIVE_AUDIO_ID, false))
            .unwrap();
        engine.step(InputState::default()).unwrap();

        let full: serde_json::Value =
            serde_json::from_str(&crate::json_f64::to_string(&observe(&engine)).unwrap()).unwrap();
        let slim: serde_json::Value =
            serde_json::from_str(&crate::json_f64::to_string(&observe_player(&engine)).unwrap())
                .unwrap();

        assert_eq!(slim["tick"], full["tick"]);
        assert_eq!(slim["scene"], full["scene"]);
        assert_eq!(slim["events"], full["events"]);
        assert_eq!(slim.get("audio_mix"), full.get("audio_mix"));
        assert_eq!(slim.get("audio_mix_error"), full.get("audio_mix_error"));

        assert!(
            full["entities"].as_array().unwrap().len() >= 2,
            "Full game_host_state_json retains all render entities"
        );
        let expected_translation = full["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entity| entity["id"] == AUDIO_ID)
            .unwrap()["translation"]
            .clone();
        assert_eq!(
            slim["entities"],
            json!([{"id": AUDIO_ID, "translation": expected_translation}])
        );
    }

    #[test]
    fn player_host_projection_emits_empty_entities_when_no_audio_source_is_active() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        let mut scene = mixer_scene();
        scene.entities.insert(
            "50000000-0000-4000-8000-000000000002".into(),
            EntityDef {
                label: "Mesh prop".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!({"translation": [1, 2, 3], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}),
                    ),
                    (
                        "engine.presentation@1".into(),
                        json!({"role": "decoration", "active": true}),
                    ),
                    (
                        "engine.shape@1".into(),
                        json!({"kind": "box", "color": [0.2, 0.5, 0.8]}),
                    ),
                ]),
            },
        );
        let mut engine = builder.build(scene, 17).unwrap();
        engine.step(InputState::default()).unwrap();

        let full: serde_json::Value =
            serde_json::from_str(&crate::json_f64::to_string(&observe(&engine)).unwrap()).unwrap();
        let slim: serde_json::Value =
            serde_json::from_str(&crate::json_f64::to_string(&observe_player(&engine)).unwrap())
                .unwrap();

        assert_eq!(slim["tick"], full["tick"]);
        assert_eq!(slim["scene"], full["scene"]);
        assert_eq!(slim["events"], full["events"]);
        assert_eq!(slim["audio_mix"], full["audio_mix"]);
        assert!(slim.get("audio_mix_error").is_none());
        assert!(!full["entities"].as_array().unwrap().is_empty());
        assert_eq!(slim["entities"], json!([]));
    }
}
