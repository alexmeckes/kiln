#[cfg(feature = "physics2d")]
use super::*;
#[cfg(feature = "physics2d")]
use engine_core::Transform;
use engine_features::InputBinding;
#[cfg(feature = "physics2d")]
use engine_features::{InputMap, SpriteAnimation, UiElement};
#[cfg(feature = "physics2d")]
use engine_model::{Diagnostic, Scene};
#[cfg(feature = "physics2d")]
use serde::de::DeserializeOwned;
#[cfg(feature = "physics2d")]
use std::collections::BTreeSet;

#[cfg(feature = "physics2d")]
fn read<T: DeserializeOwned>(
    scene: &Scene,
    id: &str,
    name: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<T> {
    match scene
        .entities
        .get(id)
        .and_then(|e| e.components.get(name))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
    {
        Some(value) => Some(value),
        None => {
            diagnostics.push(Diagnostic::new(
                "character_binding",
                format!("/entities/{id}/components/{name}"),
                format!(
                    "Recipe requires a valid {name} here; repair the binding or add the component"
                ),
            ));
            None
        }
    }
}

/// This validates declared wiring, not arbitrary trusted callback side effects.
/// It is shared by scene admission and the read-only authoring operation.
#[cfg(feature = "physics2d")]
pub fn validate_character_wiring(scene: &Scene, pause_action: &str) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let actors: Vec<_> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.components.contains_key(CHARACTER))
        .collect();
    if actors.len() > 1 {
        d.push(Diagnostic::new("character_capacity","/entities","This local-input recipe supports one character per scene; split input ownership explicitly"));
        // Reject capacity before scanning every actor against every input owner.
        return d;
    }
    for (id, _) in actors {
        let Some(c) = read::<ControllableCharacter2d>(scene, id, CHARACTER, &mut d) else {
            continue;
        };
        if let Err(message) = super::character::validate_config(&c) {
            d.push(Diagnostic::new(
                "character_config",
                format!("/entities/{id}/components/{CHARACTER}"),
                message,
            ));
            continue;
        }
        if [id.as_str(), &c.visual, &c.camera, &c.hud]
            .into_iter()
            .collect::<BTreeSet<_>>()
            .len()
            != 4
        {
            d.push(Diagnostic::new(
                "character_binding_alias",
                format!("/entities/{id}/components/{CHARACTER}"),
                "Actor, visual, camera and HUD must be four distinct entities",
            ));
        }
        for target in [id.as_str(), &c.camera] {
            if scene
                .entities
                .get(target)
                .is_some_and(|e| e.parent.is_some())
            {
                d.push(Diagnostic::new("character_parent",format!("/entities/{target}/parent"),"Recipe actor and camera must be unparented; detach or use a different controller"));
            }
            if let Some(pose) = read::<Transform>(scene, target, "engine.transform3d@1", &mut d)
                && (pose.scale != [1.; 3] || pose.rotation != [0., 0., 0., 1.])
            {
                d.push(Diagnostic::new("character_frame",format!("/entities/{target}/components/engine.transform3d@1"),"Recipe requires unit scale and identity rotation; size the visual independently"));
            }
        }
        if scene
            .entities
            .get(&c.visual)
            .and_then(|e| e.parent.as_deref())
            != Some(id)
        {
            d.push(Diagnostic::new(
                "character_visual_parent",
                format!("/entities/{}/parent", c.visual),
                "Visual must be a direct child of the actor",
            ));
        }
        for target in [id.as_str(), &c.visual, &c.camera, &c.hud] {
            if let Some(entity) = scene.entities.get(target) {
                for component in [
                    "engine.navigation_agent2d@1",
                    "engine.platformer_agent2d@1",
                    "engine.character_motor2d@1",
                    "engine.character_controller2d@1",
                    "engine.character_platform2d@1",
                    "engine.network_owner@1",
                    "engine.behavior@1",
                    "engine.behavior_tree@1",
                    "engine.sequence@1",
                    "engine.animation@1",
                    "engine.rigid_body@1",
                ] {
                    if entity.components.contains_key(component) {
                        d.push(Diagnostic::new("character_authority_conflict",format!("/entities/{target}/components/{component}"),"This component conflicts with the recipe's exclusive local movement/presentation ownership; remove it or use a separate controller"));
                    }
                }
                if target != id
                    && (entity.components.contains_key("engine.rigid_body2d@1")
                        || entity.components.contains_key("engine.top_down_motor2d@1"))
                {
                    d.push(Diagnostic::new(
                        "character_physical_binding",
                        format!("/entities/{target}/components"),
                        "Visual, camera and HUD must be nonphysical",
                    ));
                }
            }
        }
        let body = read::<engine_physics2d::RigidBody2d>(
            scene,
            id,
            engine_physics2d::RIGID_BODY2D,
            &mut d,
        );
        let collider =
            read::<engine_physics2d::Collider2d>(scene, id, engine_physics2d::COLLIDER2D, &mut d);
        if body
            .is_some_and(|b| b.kind != engine_physics2d::BodyKind2d::Kinematic || !b.lock_rotation)
            || collider
                .is_some_and(|c| c.shape != engine_physics2d::ColliderShape2d::Circle || c.sensor)
        {
            d.push(Diagnostic::new(
                "character_motor_body",
                format!("/entities/{id}/components"),
                "Use a rotation-locked kinematic circle with a nonsensor collider",
            ));
        }
        read::<engine_physics2d::TopDownController2d>(
            scene,
            id,
            engine_physics2d::TOP_DOWN_CONTROLLER2D,
            &mut d,
        );
        read::<engine_physics2d::TopDownMotor2d>(
            scene,
            id,
            engine_physics2d::TOP_DOWN_MOTOR2D,
            &mut d,
        );
        read::<engine_core::Camera2d>(scene, &c.camera, "engine.camera2d@1", &mut d);
        read::<engine_core::Sprite>(scene, &c.visual, "engine.sprite@1", &mut d);
        if let Some(animation) =
            read::<SpriteAnimation>(scene, &c.visual, engine_features::SPRITE_ANIMATION, &mut d)
        {
            for clip in [&c.idle_clip, &c.move_clip] {
                if !animation.clips.get(clip).is_some_and(|c| c.looped) {
                    d.push(Diagnostic::new(
                        "character_clip",
                        format!(
                            "/entities/{}/components/{}/clips",
                            c.visual,
                            engine_features::SPRITE_ANIMATION
                        ),
                        format!("Add the required looped clip {clip}"),
                    ));
                }
            }
            if !animation.autoplay || animation.initial_clip != c.idle_clip {
                d.push(Diagnostic::new(
                    "character_animation_start",
                    format!(
                        "/entities/{}/components/{}",
                        c.visual,
                        engine_features::SPRITE_ANIMATION
                    ),
                    "Set autoplay true and initial_clip to the recipe idle clip",
                ));
            }
        }
        if let Some(input) = read::<InputMap>(scene, id, "engine.input_map@1", &mut d) {
            for action in [MOVE_X, MOVE_Y, RESPAWN, pause_action] {
                let directions: &[bool] = if [MOVE_X, MOVE_Y].contains(&action) {
                    &[false, true]
                } else {
                    &[true]
                };
                if !directions.iter().all(|positive| {
                    input
                        .bindings
                        .iter()
                        .any(|b| b.action() == action && binding_reaches(b, *positive))
                }) {
                    d.push(Diagnostic::new(
                        "character_input",
                        format!("/entities/{id}/components/engine.input_map@1/bindings"),
                        format!("Add nonzero device bindings for {action}; movement needs both signs, buttons need a positive value"),
                    ));
                }
            }
        }
        if let Some(hud) = read::<UiElement>(scene, &c.hud, engine_features::UI, &mut d)
            && !hud.binding.as_ref().is_some_and(|b| {
                b.resource == CHARACTER_STATE
                    && b.pointer == "/respawns"
                    && b.format.contains("{value}")
            })
        {
            d.push(Diagnostic::new(
                "character_hud",
                format!(
                    "/entities/{}/components/{}/binding",
                    c.hud,
                    engine_features::UI
                ),
                format!(
                    "Bind the respawn HUD to {CHARACTER_STATE} at /respawns with a {{value}} format"
                ),
            ));
        }
        // Only the actor's map owns this recipe's logical device actions. Other
        // unrelated game bindings remain legal, including the shared pause key.
        for (other, e) in &scene.entities {
            if other == id {
                continue;
            }
            if let Some(value) = e.components.get("engine.input_map@1")
                && let Ok(map) = serde_json::from_value::<InputMap>(value.clone())
                && map
                    .bindings
                    .iter()
                    .any(|b| [MOVE_X, MOVE_Y, RESPAWN].contains(&b.action()))
            {
                d.push(Diagnostic::new("character_input_owner",format!("/entities/{other}/components/engine.input_map@1"),"Move character action bindings to the recipe actor to avoid duplicate input owners"));
            }
        }
    }
    d
}

// Check declared reachability, not a live device. Existing InputMap validation
// owns device ranges; this catches inert actions and one-direction-only axes.
pub(super) fn binding_reaches(binding: &InputBinding, positive: bool) -> bool {
    match binding {
        InputBinding::Keyboard { value, .. } | InputBinding::MouseButton { value, .. } => {
            if positive {
                *value > 0.
            } else {
                *value < 0.
            }
        }
        InputBinding::GamepadButton { .. } | InputBinding::GamepadPlayerButton { .. } => positive,
        InputBinding::MouseAxis { sensitivity, .. } => *sensitivity != 0.,
        InputBinding::GamepadAxis { scale, .. } | InputBinding::GamepadPlayerAxis { scale, .. } => {
            *scale != 0.
        }
        InputBinding::PointerAxis { .. } | InputBinding::PointerPlaneAxis { .. } => true,
    }
}
