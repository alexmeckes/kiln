use super::*;
use engine_features::{InputMap, UiElement};
use engine_model::{Diagnostic, Scene};
use std::collections::BTreeSet;
fn id(value: &str) -> bool {
    super::super::character::canonical_id(value)
}
fn text(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}
pub(super) fn interactor(i: &Interactor2d) -> Result<(), String> {
    if !id(&i.hud)
        || i.targets.is_empty()
        || i.targets.len() > MAX_TARGETS
        || i.targets.iter().any(|s| !id(s))
        || i.targets.iter().collect::<BTreeSet<_>>().len() != i.targets.len()
    {
        return Err(
            "Interaction needs a canonical HUD UUID and 1..64 distinct target UUIDs".into(),
        );
    }
    Ok(())
}
pub(super) fn target(t: &InteractionTarget2d) -> Result<(), String> {
    if !t.radius.is_finite()
        || !(0.01..=100.).contains(&t.radius)
        || !text(&t.prompt)
        || !text(&t.unavailable_prompt)
    {
        return Err("Interaction needs radius 0.01..100 and printable 1..128 byte prompts".into());
    }
    if serde_json::to_vec(t).map_err(|e| e.to_string())?.len() > 32768 {
        return Err("Interaction target exceeds 32 KiB".into());
    }
    t.hold.validate()?;
    t.completion.validate()?;
    if let Some(c) = &t.eligibility {
        c.validate()?;
    }
    Ok(())
}
pub(super) fn state(s: &InteractionState) -> Result<(), String> {
    if s.selected.as_ref().is_some_and(|v| !id(v))
        || s.respawns > engine_core::MAX_TICK
        || s.progress_percent > 100
        || s.prompt.len() > 192
        || s.prompt.chars().any(char::is_control)
    {
        return Err("Invalid interaction state bounds".into());
    }
    Ok(())
}
pub fn validate_interaction_wiring(scene: &Scene, registry: &BehaviorRegistry) -> Vec<Diagnostic> {
    let owners: Vec<_> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.components.contains_key(INTERACTOR))
        .collect();
    let targets: Vec<_> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.components.contains_key(INTERACTION_TARGET))
        .collect();
    let mut d = vec![];
    if owners.len() > 1 || targets.len() > MAX_TARGETS {
        return vec![Diagnostic::new(
            "interaction_capacity",
            "/entities",
            "Use one local interactor and at most 64 targets",
        )];
    }
    if owners.is_empty() {
        if !targets.is_empty() {
            d.push(Diagnostic::new(
                "interaction_owner",
                "/entities",
                "Interaction targets require an explicit local interactor",
            ));
        }
        return d;
    }
    let (owner, entity) = owners[0];
    let Ok(i) = serde_json::from_value::<Interactor2d>(entity.components[INTERACTOR].clone())
    else {
        return d;
    };
    let mut error =
        |code: &str, path: String, message: String| d.push(Diagnostic::new(code, path, message));
    if let Err(e) = interactor(&i) {
        error(
            "interaction_config",
            format!("/entities/{owner}/components/{INTERACTOR}"),
            e,
        );
        return d;
    }
    if !entity.components.contains_key(CHARACTER) {
        error(
            "interaction_actor",
            format!("/entities/{owner}"),
            "Bind the interactor to the controllable character actor".into(),
        );
    }
    if i.hud == *owner || i.targets.contains(owner) || i.targets.contains(&i.hud) {
        error(
            "interaction_alias",
            format!("/entities/{owner}/components/{INTERACTOR}"),
            "Actor, dedicated HUD and targets must be distinct".into(),
        );
    }
    let character = entity.components.get(CHARACTER);
    if character.is_some_and(|c| {
        [&c["hud"], &c["visual"], &c["camera"]]
            .into_iter()
            .any(|v| v.as_str() == Some(&i.hud))
    }) {
        error(
            "interaction_hud",
            format!("/entities/{}/components/engine.ui@1", i.hud),
            "Use a dedicated interaction HUD, separate from character bindings".into(),
        );
    }
    let hud = scene
        .entities
        .get(&i.hud)
        .and_then(|e| e.components.get(engine_features::UI))
        .and_then(|v| serde_json::from_value::<UiElement>(v.clone()).ok());
    if !hud.is_some_and(|u| {
        u.binding.is_some_and(|b| {
            b.resource == INTERACTION_STATE && b.pointer == "/prompt" && b.format == "{value}"
        })
    }) {
        error(
            "interaction_hud",
            format!("/entities/{}/components/engine.ui@1", i.hud),
            format!("Bind UI to {INTERACTION_STATE} /prompt with format {{value}}"),
        );
    }
    let map = entity
        .components
        .get("engine.input_map@1")
        .and_then(|v| serde_json::from_value::<InputMap>(v.clone()).ok());
    if !map.is_some_and(|m| {
        m.bindings.iter().any(|b| {
            b.action() == INTERACT && super::super::character_validation::binding_reaches(b, true)
        })
    }) {
        error(
            "interaction_input",
            format!("/entities/{owner}/components/engine.input_map@1"),
            format!("Bind a positive device input to {INTERACT}"),
        );
    }
    for (other, e) in &scene.entities {
        if other != owner
            && e.components
                .get("engine.input_map@1")
                .and_then(|v| serde_json::from_value::<InputMap>(v.clone()).ok())
                .is_some_and(|m| m.bindings.iter().any(|b| b.action() == INTERACT))
        {
            error(
                "interaction_input_owner",
                format!("/entities/{other}/components/engine.input_map@1"),
                "Only the interactor's input map may bind character.interact".into(),
            );
        }
    }
    for target in &i.targets {
        if !scene
            .entities
            .get(target)
            .is_some_and(|e| e.components.contains_key(INTERACTION_TARGET))
        {
            error(
                "interaction_target",
                format!("/entities/{target}"),
                "Add the bound interaction target component".into(),
            );
        }
    }
    let commands = registry.command_descriptors();
    for (target, e) in targets {
        if !i.targets.contains(target) {
            error(
                "interaction_target_owner",
                format!("/entities/{target}"),
                "List this target in the local interactor's explicit targets".into(),
            );
        }
        let Ok(t) =
            serde_json::from_value::<InteractionTarget2d>(e.components[INTERACTION_TARGET].clone())
        else {
            continue;
        };
        let path = format!("/entities/{target}/components/{INTERACTION_TARGET}");
        if let Err(message) = registry.validate_bound_command(scene, target, &t.completion) {
            error("interaction_command", format!("{path}/completion"), message);
        }
        if let Some(command) = commands
            .iter()
            .find(|d| d.name == t.completion.call.capability)
        {
            let destination = t
                .completion
                .call
                .target
                .as_ref()
                .and_then(|name| {
                    t.completion
                        .bindings
                        .iter()
                        .find(|b| &b.name == name)
                        .map(|b| b.entity_id.as_str())
                })
                .unwrap_or(target);
            let protected = destination == owner
                || destination == i.hud
                || character.is_some_and(|c| {
                    [&c["visual"], &c["camera"], &c["hud"]]
                        .into_iter()
                        .any(|v| v.as_str() == Some(destination))
                });
            let reserved = [
                INTERACTOR,
                INTERACTION_TARGET,
                INTERACTION_PROGRESS,
                INTERACTION_STATE,
                super::super::CHARACTER_STATE,
            ];
            let owned = [
                "engine.transform3d@1",
                "engine.top_down_motor2d@1",
                "engine.sprite_animation@1",
                "engine.sprite_animation_state@1",
                "engine.camera2d@1",
                "engine.ui@1",
                "engine.ui_state@1",
            ];
            if command.writes.iter().any(|w| {
                reserved.contains(&w.as_str()) || (protected && owned.contains(&w.as_str()))
            }) {
                error("interaction_authority", format!("{path}/completion"), "Completion declares writes to recipe-owned state; target a game-owned recipient and respect movement/presentation authority".into());
            }
        }
        if let Some(c) = &t.eligibility
            && let Err(message) = registry.validate_bound_condition(scene, target, c)
        {
            error(
                "interaction_condition",
                format!("{path}/eligibility"),
                message,
            );
        }
    }
    d
}
