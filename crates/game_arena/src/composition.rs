//! Explicit bundled-scene and world composition. Generic runtimes do not install this module.
use engine_core::{EngineBuilder, Plugin};
use engine_model::Scene;
use std::collections::BTreeMap;
pub fn install_types(builder: &mut EngineBuilder) -> Result<(), String> {
    crate::ArenaTypesPlugin.build(builder)
}

pub fn install_for_scene(builder: &mut EngineBuilder, scene: &Scene) -> Result<(), String> {
    if scene
        .entities
        .values()
        .any(|entity| entity.components.contains_key("game.player@1"))
    {
        crate::ArenaPlugin.build(builder)
    } else {
        install_types(builder)
    }
}

/// A bundled arena world needs the same gameplay contract in every member.
/// Mixed worlds must select an explicit application instead of changing the
/// catalog as they transition between scenes.
pub fn install_for_scenes(
    builder: &mut EngineBuilder,
    scenes: &BTreeMap<String, Scene>,
) -> Result<(), String> {
    if scenes.values().any(|scene| {
        scene
            .entities
            .values()
            .any(|entity| entity.components.contains_key("game.player@1"))
    }) {
        let every_scene_has_one_player = scenes.values().all(|scene| {
            scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key("game.player@1"))
                .count()
                == 1
        });
        if !every_scene_has_one_player {
            return Err(
                "Mixed legacy-arena and generic scenes require a custom application \
                 factory; the bundled arena needs exactly one player in every scene"
                    .into(),
            );
        }
        crate::ArenaPlugin.build(builder)
    } else {
        install_types(builder)
    }
}
