#[cfg(feature = "physics2d")]
use super::*;
#[cfg(feature = "physics2d")]
use engine_core::{Camera2d, Sprite, Transform};
#[cfg(feature = "physics2d")]
use engine_features::{InputBinding, InputMap, UiBinding, UiElement};
use engine_model::EntityDef;
#[cfg(feature = "physics2d")]
use engine_physics2d::*;
use serde::{Deserialize, Serialize};
#[cfg(feature = "physics2d")]
use serde_json::json;
use std::collections::BTreeMap;
#[cfg(feature = "physics2d")]
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterRecipeOptions {
    pub actor: String,
    pub visual: String,
    pub camera: String,
    pub hud: String,
    pub texture: String,
    pub animation: engine_features::SpriteAnimation,
    pub idle_clip: String,
    pub move_clip: String,
    pub spawn: [f32; 2],
    pub max_speed: f32,
}
/// Deterministic fragment only; the caller validates the complete destination and
/// publishes through original document/catalog guards. Never overwrite entities.
#[cfg(feature = "physics2d")]
pub fn prepare_character_entities(
    options: &CharacterRecipeOptions,
    pause_action: &str,
) -> Result<BTreeMap<String, EntityDef>, String> {
    let ids = [
        &options.actor,
        &options.visual,
        &options.camera,
        &options.hud,
    ];
    if ids.iter().any(|id| !super::character::canonical_id(id))
        || ids.into_iter().collect::<BTreeSet<_>>().len() != 4
    {
        return Err("Provide four distinct canonical entity UUIDs".into());
    }
    if options.texture.len() != 64
        || !options
            .texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Texture must be an imported lowercase SHA256 identifier".into());
    }
    if !options.max_speed.is_finite() || !(0.01..=100.).contains(&options.max_speed) {
        return Err("Maximum speed must be 0.01..100 meters/second".into());
    }
    let config = ControllableCharacter2d {
        visual: options.visual.clone(),
        camera: options.camera.clone(),
        hud: options.hud.clone(),
        spawn: options.spawn,
        idle_clip: options.idle_clip.clone(),
        move_clip: options.move_clip.clone(),
    };
    super::character::validate_config(&config)?;
    engine_features::validate_sprite_animation(&options.animation)?;
    let bindings = [
        ("KeyA", MOVE_X, -1.),
        ("KeyD", MOVE_X, 1.),
        ("KeyS", MOVE_Y, -1.),
        ("KeyW", MOVE_Y, 1.),
        ("KeyR", RESPAWN, 1.),
        ("Escape", pause_action, 1.),
    ]
    .into_iter()
    .map(|(code, action, value)| InputBinding::Keyboard {
        code: code.into(),
        action: action.into(),
        value,
    })
    .collect();
    let pose = Transform {
        translation: [options.spawn[0], options.spawn[1], 0.],
        ..Default::default()
    };
    let entities = BTreeMap::from([
        (
            options.actor.clone(),
            EntityDef {
                label: "Controllable character".into(),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(pose)),
                    (CHARACTER.into(), json!(config)),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Circle,
                            ..Default::default()
                        }),
                    ),
                    (
                        TOP_DOWN_CONTROLLER2D.into(),
                        json!(TopDownController2d {
                            max_speed: options.max_speed,
                            ..Default::default()
                        }),
                    ),
                    (TOP_DOWN_MOTOR2D.into(), json!(TopDownMotor2d::default())),
                    (
                        "engine.input_map@1".into(),
                        json!(InputMap {
                            bindings,
                            pointer_lock: false
                        }),
                    ),
                ]),
            },
        ),
        (
            options.visual.clone(),
            EntityDef {
                label: "Character sprite".into(),
                parent: Some(options.actor.clone()),
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        "engine.sprite@1".into(),
                        json!(Sprite {
                            texture: options.texture.clone(),
                            ..Default::default()
                        }),
                    ),
                    (
                        engine_features::SPRITE_ANIMATION.into(),
                        json!(options.animation),
                    ),
                ]),
            },
        ),
        (
            options.camera.clone(),
            EntityDef {
                label: "Character camera".into(),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(pose)),
                    (
                        "engine.camera2d@1".into(),
                        json!(Camera2d {
                            height: 12.,
                            minimum_width: 0.,
                            viewport_insets: [0.; 4],
                            offset: [0.; 2],
                        }),
                    ),
                ]),
            },
        ),
        (
            options.hud.clone(),
            EntityDef {
                label: "Respawn HUD".into(),
                parent: None,
                components: BTreeMap::from([(
                    engine_features::UI.into(),
                    json!(UiElement {
                        rect: [12., 12., 240., 32.],
                        fit_viewport: true,
                        binding: Some(UiBinding {
                            resource: CHARACTER_STATE.into(),
                            pointer: "/respawns".into(),
                            format: "Respawns: {value}".into()
                        }),
                        ..Default::default()
                    }),
                )]),
            },
        ),
    ]);
    Ok(entities)
}

#[cfg(not(feature = "physics2d"))]
pub fn prepare_character_entities(
    _: &CharacterRecipeOptions,
    _: &str,
) -> Result<BTreeMap<String, EntityDef>, String> {
    Err("Controllable character recipe requires the physics2d Cargo feature".into())
}
