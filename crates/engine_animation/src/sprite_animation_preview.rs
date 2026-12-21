use super::*;
use engine_core::{EngineBuilder, InputState, RenderEntity, SystemDescriptor};
use engine_model::{EntityDef, Scene};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteAnimationPreview {
    /// Detached static sampled scene, with no animation source or runtime state.
    pub scene: Scene,
    pub entity: String,
    pub ticks: u32,
    pub frame: String,
    pub state: SpriteAnimationState,
    pub presentation: Vec<RenderEntity>,
}
/// Isolated fixed-tick preview retaining transform ancestry and only the selected
/// sprite. It never starts game systems or alters the supplied authored scene.
/// An optional clip changes this preview only; autoplay is forced on privately.
pub fn preview_sprite_animation(
    scene: &Scene,
    entity: &str,
    clip: Option<&str>,
    ticks: u32,
) -> Result<SpriteAnimationPreview, String> {
    if scene.entities.len() > engine_model::MAX_ENTITIES || ticks > 600 {
        return Err("Sprite preview requires a bounded scene and at most 600 ticks".into());
    }
    let original = scene
        .entities
        .get(entity)
        .ok_or("Sprite preview entity does not exist")?;
    let mut source: SpriteAnimation = serde_json::from_value(
        original
            .components
            .get(SPRITE_ANIMATION)
            .ok_or("Entity has no sprite animation")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    validate_sprite_animation(&source)?;
    if let Some(clip) = clip {
        if !source.clips.contains_key(clip) {
            return Err(format!("Unknown sprite preview clip {clip}"));
        }
        source.initial_clip = clip.into();
    }
    source.autoplay = true;
    let mut entities = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut cursor = Some(entity.to_owned());
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            return Err("Sprite preview transform ancestry contains a cycle".into());
        }
        let original = scene
            .entities
            .get(&id)
            .ok_or("Sprite preview ancestor is missing")?;
        let mut components = BTreeMap::new();
        if let Some(transform) = original.components.get("engine.transform3d@1") {
            components.insert("engine.transform3d@1".into(), transform.clone());
        }
        if id == entity {
            components.insert(
                "engine.sprite@1".into(),
                original
                    .components
                    .get("engine.sprite@1")
                    .ok_or("Sprite animation requires a Sprite")?
                    .clone(),
            );
            components.insert(
                SPRITE_ANIMATION.into(),
                serde_json::to_value(&source).map_err(|e| e.to_string())?,
            );
        }
        entities.insert(
            id,
            EntityDef {
                label: original.label.clone(),
                parent: original.parent.clone(),
                components,
            },
        );
        cursor = original.parent.clone();
    }
    let mut isolated = Scene {
        schema_version: scene.schema_version,
        id: scene.id.clone(),
        label: "Sprite animation preview".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    crate::animation_observations::register(&mut builder)?;
    super::register(&mut builder)?;
    builder.add_startup_system(
        SystemDescriptor::new("features.initialize"),
        super::initialize,
    )?;
    builder.add_system(
        SystemDescriptor::new("features.sprite_animation")
            .writes(crate::ANIMATION_OBSERVATIONS)
            .reads(SPRITE_ANIMATION)
            .writes(SPRITE_ANIMATION_STATE),
        super::update,
    )?;
    builder.add_restore_validator(super::validate_world);
    let mut run = builder.build(isolated.clone(), 0)?;
    run.advance(ticks, InputState::default())?;
    let state = run
        .world()
        .get::<SpriteAnimationState>(entity)
        .unwrap()
        .clone();
    let frame = sprite_frame(&source, &state)?.0.to_owned();
    let presentation = run.presentation();
    let sprite = presentation
        .iter()
        .find(|value| value.id == entity)
        .and_then(|value| value.sprite.as_ref())
        .ok_or("Sprite preview produced no sprite")?;
    let components = &mut isolated.entities.get_mut(entity).unwrap().components;
    components.remove(SPRITE_ANIMATION);
    components.insert(
        "engine.sprite@1".into(),
        serde_json::to_value(sprite).map_err(|e| e.to_string())?,
    );
    Ok(SpriteAnimationPreview {
        scene: isolated,
        entity: entity.into(),
        ticks,
        frame,
        state,
        presentation,
    })
}
