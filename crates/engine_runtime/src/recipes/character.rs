use engine_core::{Component, EngineBuilder, Plugin};
#[cfg(feature = "physics2d")]
use engine_core::{EngineWorld, SystemDescriptor, TickContext, Transform};
#[cfg(feature = "physics2d")]
use engine_features::{SPRITE_ANIMATION_STATE, SpriteAnimationState};
#[cfg(feature = "physics2d")]
use engine_physics2d::{
    TOP_DOWN_CONTROLLER2D, TOP_DOWN_MOTOR2D, TopDownController2d, TopDownMotor2d,
    set_top_down_velocity,
};
use serde::{Deserialize, Serialize};
#[cfg(feature = "physics2d")]
use serde_json::json;

pub const CHARACTER: &str = "engine.controllable_character2d@1";
pub const CHARACTER_STATE: &str = "engine.controllable_character_state@1";
pub const MOVE_X: &str = "character.move_x";
pub const MOVE_Y: &str = "character.move_y";
pub const RESPAWN: &str = "character.respawn";
pub const CONTROL_SYSTEM: &str = "recipe.character.controls";
pub const PRESENTATION_SYSTEM: &str = "recipe.character.presentation";

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllableCharacter2d {
    pub visual: String,
    pub camera: String,
    pub hud: String,
    pub spawn: [f32; 2],
    pub idle_clip: String,
    pub move_clip: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterState {
    pub respawn_held: bool,
    pub respawns: u64,
    pub moving: bool,
}
pub struct ControllableCharacterPlugin;
#[cfg(feature = "physics2d")]
impl Plugin for ControllableCharacterPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        let catalog = b.catalog();
        for system in ["physics2d.step", "features.sprite_animation", "features.ui"] {
            if !catalog["systems"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["name"] == system))
            {
                return Err(format!(
                    "ControllableCharacterPlugin requires {system}; install Physics2dPlugin then FeaturesPlugin first"
                ));
            }
        }
        let pause=catalog["extensions"]["engine.player_controls@1"]["pause_action"].as_str()
            .ok_or("ControllableCharacterPlugin requires existing kernel player controls; call enable_player_controls or register_player_controls first")?.to_owned();
        if [MOVE_X, MOVE_Y, RESPAWN].contains(&pause.as_str()) {
            return Err("Character movement/respawn actions cannot also own pause".into());
        }
        b.register_action(MOVE_X, "Local character horizontal axis", -1., 1.)?;
        b.register_action(MOVE_Y, "Local character vertical axis", -1., 1.)?;
        b.register_action(RESPAWN, "Request edge-triggered local respawn", 0., 1.)?;
        b.register_component::<ControllableCharacter2d>(CHARACTER,json!({
            "description":"Opt-in controllable character recipe. One local unparented XY actor; explicit visual, camera and HUD bindings.",
            "requires":[TOP_DOWN_CONTROLLER2D,TOP_DOWN_MOTOR2D,"engine.input_map@1"],
            "entity_references":["/visual","/camera","/hud"],
            "fields":{"visual":"direct sprite child UUID","camera":"unparented Camera2d UUID","hud":"UiElement UUID bound to respawns","spawn":"local/world XY within +/-10000","idle_clip":"looped sprite clip","move_clip":"distinct looped sprite clip"}
        }), validate_config)?;
        b.register_resource(CHARACTER_STATE, CharacterState::default(), |s| {
            if s.respawns <= engine_core::MAX_TICK {
                Ok(())
            } else {
                Err("Respawn counter exceeds safe integer bound".into())
            }
        })?;
        b.model_registry_mut()
            .register_scene_validator("engine.controllable_character2d.wiring@1", move |scene| {
                super::validate_character_wiring(scene, &pause)
            })?;
        b.add_system(
            SystemDescriptor::new(CONTROL_SYSTEM)
                .before("physics2d.step")
                .reads(CHARACTER)
                .reads(TOP_DOWN_CONTROLLER2D)
                .writes(TOP_DOWN_MOTOR2D)
                .writes(CHARACTER_STATE)
                .writes("engine.transform3d@1"),
            controls,
        )?;
        b.add_system(
            SystemDescriptor::new(PRESENTATION_SYSTEM)
                .after("physics2d.step")
                .before("features.sprite_animation")
                .before("features.ui")
                .reads(CHARACTER)
                .reads(TOP_DOWN_MOTOR2D)
                .writes(SPRITE_ANIMATION_STATE)
                .writes(CHARACTER_STATE)
                .writes("engine.transform3d@1"),
            presentation,
        )?;
        Ok(())
    }
}
#[cfg(feature = "physics2d")]
pub(super) fn validate_config(c: &ControllableCharacter2d) -> Result<(), String> {
    if c.spawn.iter().any(|v| !v.is_finite() || v.abs() > 10000.)
        || [&c.visual, &c.camera, &c.hud]
            .iter()
            .any(|id| !canonical_id(id))
        || [&c.idle_clip, &c.move_clip]
            .iter()
            .any(|s| s.is_empty() || s.len() > 96 || s.chars().any(char::is_control))
        || c.idle_clip == c.move_clip
    {
        return Err(
            "Character needs canonical binding UUIDs, bounded spawn and two distinct named clips"
                .into(),
        );
    }
    Ok(())
}
pub(super) fn canonical_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
#[cfg(feature = "physics2d")]
fn controls(w: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    for id in w.query::<ControllableCharacter2d>() {
        let config = w.get::<ControllableCharacter2d>(&id).unwrap().clone();
        let blocked = super::game_flow::blocks_controls(w);
        let held = !blocked && c.input.action(RESPAWN) > 0.;
        let state = w
            .resource_mut::<CharacterState>()
            .ok_or("Missing character state")?;
        let reset = held && !state.respawn_held;
        state.respawn_held = held;
        if reset {
            state.respawns = state
                .respawns
                .checked_add(1)
                .filter(|n| *n <= engine_core::MAX_TICK)
                .ok_or("Respawn counter exhausted")?;
        }
        let velocity = if blocked {
            [0.; 2]
        } else if reset {
            let pose = w
                .get_mut::<Transform>(&id)
                .ok_or("Character pose missing")?;
            pose.translation[0] = config.spawn[0];
            pose.translation[1] = config.spawn[1];
            [0.; 2]
        } else {
            let speed = w
                .get::<TopDownController2d>(&id)
                .ok_or("Character controller missing")?
                .max_speed;
            [
                c.input.action(MOVE_X) * speed,
                c.input.action(MOVE_Y) * speed,
            ]
        };
        // The motor clamps diagonals. Never write solver outputs or a receipt.
        set_top_down_velocity(w, &id, velocity)?;
    }
    Ok(())
}
#[cfg(feature = "physics2d")]
fn presentation(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in w.query::<ControllableCharacter2d>() {
        let config = w.get::<ControllableCharacter2d>(&id).unwrap().clone();
        let moving = w
            .get::<TopDownMotor2d>(&id)
            .and_then(|m| m.receipt.as_ref())
            .is_some_and(|r| r.applied_translation.iter().any(|d| d.abs() > 0.000001));
        w.resource_mut::<CharacterState>()
            .ok_or("Missing character state")?
            .moving = moving;
        let clip = if moving {
            &config.move_clip
        } else {
            &config.idle_clip
        };
        if w.get::<SpriteAnimationState>(&config.visual)
            .is_none_or(|s| &s.clip != clip)
        {
            engine_features::sprite_set_clip(w, &config.visual, clip, false)?;
        }
        let position = w
            .get::<Transform>(&id)
            .ok_or("Character pose missing")?
            .translation;
        let camera = w
            .get_mut::<Transform>(&config.camera)
            .ok_or("Character camera missing")?;
        camera.translation[0] = position[0];
        camera.translation[1] = position[1];
    }
    Ok(())
}

#[cfg(not(feature = "physics2d"))]
impl Plugin for ControllableCharacterPlugin {
    fn build(&self, _: &mut EngineBuilder) -> Result<(), String> {
        Err("Controllable character recipe requires the physics2d Cargo feature".into())
    }
}
