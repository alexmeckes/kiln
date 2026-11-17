//! Opt-in, executable compositions of existing engine systems. Game policy
//! (health, rewards and when to request a respawn) remains in the game.
mod character;
mod game_flow;
mod interaction;
pub use game_flow::*;
pub use interaction::*;
mod character_authoring;
mod character_validation;
pub use character::*;
pub use character_authoring::{CharacterRecipeOptions, prepare_character_entities};
#[cfg(feature = "physics2d")]
pub use character_validation::validate_character_wiring;

use serde_json::{Value, json};

pub const CHARACTER_RECIPE: &str = "controllable_character2d@1";

/// A recipe is discoverable even when absent from the selected application.
/// Availability is explicit; discovery never installs plugins or runs startup.
pub fn character_recipe_descriptor(catalog: &Value) -> Value {
    let mut missing = Vec::new();
    for component in [
        CHARACTER,
        "engine.input_map@1",
        "engine.top_down_controller2d@1",
        "engine.rigid_body2d@1",
        "engine.collider2d@1",
        "engine.sprite@1",
        "engine.top_down_motor2d@1",
        "engine.sprite_animation@1",
        "engine.camera2d@1",
        "engine.ui@1",
    ] {
        if catalog["components"].get(component).is_none() {
            missing.push(component);
        }
    }
    for action in [MOVE_X, MOVE_Y, RESPAWN] {
        if catalog["actions"].get(action).is_none() {
            missing.push(action);
        }
    }
    if catalog["resources"].get(CHARACTER_STATE).is_none() {
        missing.push(CHARACTER_STATE);
    }
    for system in [
        CONTROL_SYSTEM,
        PRESENTATION_SYSTEM,
        "physics2d.step",
        "features.sprite_animation",
        "features.ui",
    ] {
        if !catalog["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == system))
        {
            missing.push(system);
        }
    }
    if catalog["extensions"]["engine.player_controls@1"]["pause_action"]
        .as_str()
        .is_none()
    {
        missing.push("engine.player_controls@1");
    }
    json!({
        "description":"Controllable local 2D character: logical input, swept circle movement, sprite locomotion, following XY camera, respawn HUD, pause and exact saved continuation.",
        "version":1,"available":cfg!(feature = "physics2d") && missing.is_empty(),"missing":missing,
        "feature":"physics2d","feature_enabled":cfg!(feature = "physics2d"),
        "install":"Register player controls, then Physics2dPlugin, FeaturesPlugin and engine_runtime::recipes::ControllableCharacterPlugin in the selected application factory; rebuild native and Wasm.",
        "actions":{"x":MOVE_X,"y":MOVE_Y,"respawn":RESPAWN,"pause":catalog["extensions"]["engine.player_controls@1"]["pause_action"]},
        "operations":{"prepare":{"command":"character","operation":"prepare_controllable"},"validate":{"command":"character","operation":"validate_controllable"}},
        "ordering":[[CONTROL_SYSTEM,"physics2d.step"],["physics2d.step",PRESENTATION_SYSTEM],[PRESENTATION_SYSTEM,"features.sprite_animation"],[PRESENTATION_SYSTEM,"features.ui"]],
        "authority":{"movement":"physics2d.step; recipe only writes motor intent and explicit pre-step respawn pose","animation":"sprite_set_clip adapter; actual completed movement chooses idle/move","camera":"recipe follows completed actor XY; camera stays nonphysical","pause":"existing kernel player controls; no second toggle"},
        "bounds":"One local character per scene; unparented unit-scale actor and camera, direct nonphysical sprite child, dedicated HUD. No navigation/behavior/sequence ownership on recipe entities. No platformer, 3D, network ownership or automatic death policy. Trusted callbacks remain responsible for honoring write ownership.",
        "save":"Respawn edge, count, sprite clock, camera pose and full solver state are checkpointed. Respawn never resets solver velocity/cache or resets health/objectives. Resume uses the registered pause authority.",
        "guide":"docs/controllable-character.md"
    })
}

#[cfg(not(feature = "physics2d"))]
pub fn validate_character_wiring(
    _: &engine_model::Scene,
    _: &str,
) -> Vec<engine_model::Diagnostic> {
    vec![engine_model::Diagnostic::new(
        "feature_disabled",
        "/",
        "Controllable character recipe requires the physics2d Cargo feature",
    )]
}
