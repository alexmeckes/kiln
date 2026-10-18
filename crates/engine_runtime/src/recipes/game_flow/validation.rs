use super::*;
use crate::recipes::*;
use engine_features::{InputBinding, InputMap, UiElement};
use engine_model::{Diagnostic, Scene};
use std::collections::BTreeSet;
fn text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
pub(super) fn config(s: &ObjectiveGameFlow2d) -> Result<(), String> {
    if !super::super::character::canonical_id(&s.hud)
        || s.objectives.is_empty()
        || s.objectives.len() > 32
        || !text(&s.won_text, 128)
        || !text(&s.failed_text, 128)
    {
        return Err(
            "Flow needs a HUD UUID, 1..32 objectives and printable result texts (1..128 bytes)"
                .into(),
        );
    }
    let mut targets = BTreeSet::new();
    for (name, o) in &s.objectives {
        if !text(name, 64)
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || !text(&o.label, 96)
            || o.targets.is_empty()
            || o.targets.len() > 64
            || o.required_count == 0
            || o.required_count as usize > o.targets.len()
            || o.prerequisites.len() > 32
        {
            return Err(
                "Invalid objective name, label, target/count or prerequisite bounds".into(),
            );
        }
        for t in &o.targets {
            if !super::super::character::canonical_id(t) || !targets.insert(t) {
                return Err(
                    "Each objective target must be a unique canonical UUID across the run".into(),
                );
            }
        }
        let p: BTreeSet<_> = o.prerequisites.iter().collect();
        if p.len() != o.prerequisites.len() || p.iter().any(|p| !s.objectives.contains_key(*p)) {
            return Err("Duplicate or missing prerequisite objective".into());
        }
    }
    if targets.len() > 64
        || s.win_objectives.is_empty()
        || s.win_objectives.len() > 32
        || s.win_objectives.iter().collect::<BTreeSet<_>>().len() != s.win_objectives.len()
        || s.win_objectives
            .iter()
            .any(|n| !s.objectives.contains_key(n))
    {
        return Err("Use at most 64 sources and distinct existing victory objective names".into());
    }
    let mut visited = BTreeSet::new();
    for _ in 0..s.objectives.len() {
        for (n, o) in &s.objectives {
            if o.prerequisites.iter().all(|p| visited.contains(p)) {
                visited.insert(n.clone());
            }
        }
    }
    if visited.len() != s.objectives.len() {
        return Err("Objective prerequisite cycle".into());
    }
    s.reset.validate()?;
    if let Some(c) = &s.failure {
        c.validate()?;
    }
    if serde_json::to_vec(s).map_err(|e| e.to_string())?.len() > 65536 {
        return Err("Flow config exceeds 64 KiB".into());
    }
    Ok(())
}
pub(super) fn state(s: &GameFlowState) -> Result<(), String> {
    if (!s.source_hash.is_empty()
        && (s.source_hash.len() != 64 || !s.source_hash.bytes().all(|b| b.is_ascii_hexdigit())))
        || s.restarts > engine_core::MAX_TICK
        || s.objectives.len() > 32
        || s.objectives
            .iter()
            .any(|(n, p)| !text(n, 64) || p.count > 64)
        || s.hud.len() > 8192
    {
        return Err("Invalid game flow state bounds".into());
    }
    Ok(())
}
pub fn validate_game_flow_wiring(scene: &Scene, registry: &BehaviorRegistry) -> Vec<Diagnostic> {
    let owners: Vec<_> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.components.contains_key(GAME_FLOW))
        .collect();
    if owners.len() > 1 {
        return vec![Diagnostic::new(
            "game_flow_capacity",
            "/entities",
            "Only one local game flow may own the run",
        )];
    }
    let Some((owner, e)) = owners.first().copied() else {
        return vec![];
    };
    let Ok(s) = serde_json::from_value::<ObjectiveGameFlow2d>(e.components[GAME_FLOW].clone())
    else {
        return vec![];
    };
    let path = format!("/entities/{owner}/components/{GAME_FLOW}");
    if let Err(error) = config(&s) {
        return vec![Diagnostic::new("game_flow_config", path, error)];
    }
    let mut d = vec![];
    let mut error =
        |code: &str, message: String| d.push(Diagnostic::new(code, path.clone(), message));
    let interactor = e
        .components
        .get(INTERACTOR)
        .and_then(|v| serde_json::from_value::<Interactor2d>(v.clone()).ok());
    if let Some(i) = &interactor {
        for (name, o) in &s.objectives {
            for t in &o.targets {
                if !i.targets.contains(t)
                    || !scene
                        .entities
                        .get(t)
                        .is_some_and(|e| e.components.contains_key(INTERACTION_TARGET))
                {
                    error(
                        "game_flow_target",
                        format!("Objective {name} source {t} is not an owned interaction target"),
                    );
                }
            }
        }
    } else {
        error(
            "game_flow_actor",
            "Attach game flow to the existing interactor".into(),
        );
    }
    let mut protected = BTreeSet::from([owner.as_str(), s.hud.as_str()]);
    if let Some(i) = &interactor {
        protected.insert(&i.hud);
    }
    if let Some(c) = e.components.get(CHARACTER) {
        for key in ["visual", "camera", "hud"] {
            if let Some(id) = c[key].as_str() {
                protected.insert(id);
            }
        }
    }
    if protected.len() != 6
        || interactor
            .as_ref()
            .is_some_and(|i| i.targets.contains(&s.hud))
    {
        error(
            "game_flow_hud",
            "Use a dedicated HUD distinct from actor, targets and other recipe bindings".into(),
        );
    }
    let ui = scene
        .entities
        .get(&s.hud)
        .and_then(|e| e.components.get(engine_features::UI))
        .and_then(|v| serde_json::from_value::<UiElement>(v.clone()).ok());
    if !ui.is_some_and(|u| {
        u.binding.is_some_and(|b| {
            b.resource == GAME_FLOW_STATE && b.pointer == "/hud" && b.format == "{value}"
        })
    }) {
        error(
            "game_flow_hud",
            format!("Bind dedicated UI to {GAME_FLOW_STATE} /hud with {{value}}"),
        );
    }
    let map = e
        .components
        .get("engine.input_map@1")
        .and_then(|v| serde_json::from_value::<InputMap>(v.clone()).ok());
    if !map.as_ref().is_some_and(|m| {
        m.bindings.iter().any(|b| {
            b.action() == RESTART_RUN
                && super::super::character_validation::binding_reaches(b, true)
        })
    }) {
        error(
            "game_flow_input",
            format!("Bind positive input to {RESTART_RUN}"),
        );
    }
    // A restart button cannot also move/interact/pause, even after manual edits.
    if let Some(map) = &map {
        let bindings: Vec<_> = map
            .bindings
            .iter()
            .filter(|b| b.action() == RESTART_RUN)
            .collect();
        if bindings.len() != 1
            || !matches!(bindings[0],InputBinding::Keyboard {value,..} if *value>0.)
        {
            error(
                "game_flow_input",
                "Use exactly one positive keyboard restart binding".into(),
            );
        } else if let InputBinding::Keyboard { code, .. } = bindings[0] {
            let count = scene
                .entities
                .values()
                .filter_map(|e| e.components.get("engine.input_map@1"))
                .filter_map(|v| serde_json::from_value::<InputMap>(v.clone()).ok())
                .flat_map(|m| m.bindings)
                .filter(|b| matches!(b,InputBinding::Keyboard {code:other,..} if other==code))
                .count();
            if count != 1 {
                error(
                    "game_flow_input_collision",
                    "Restart key is shared with another binding".into(),
                );
            }
        }
    }
    for (id, e) in &scene.entities {
        if id != owner
            && e.components
                .get("engine.input_map@1")
                .and_then(|v| serde_json::from_value::<InputMap>(v.clone()).ok())
                .is_some_and(|m| m.bindings.iter().any(|b| b.action() == RESTART_RUN))
        {
            error(
                "game_flow_input_owner",
                "Only the actor input map may bind restart".into(),
            );
        }
    }
    if let Err(e) = registry.validate_bound_command(scene, owner, &s.reset) {
        error("game_flow_reset", e);
    }
    if let Some(call) = &s.failure
        && let Err(e) = registry.validate_bound_condition(scene, owner, call)
    {
        error("game_flow_failure", e);
    }
    // All interaction effects and the reset command must leave recipe authority
    // to its scheduled adapters. Metadata is advisory for trusted Rust callbacks.
    let commands = registry.command_descriptors();
    let mut calls = vec![(owner.as_str(), s.reset.clone())];
    for (id, e) in &scene.entities {
        if let Some(v) = e.components.get(INTERACTION_TARGET)
            && let Ok(t) = serde_json::from_value::<InteractionTarget2d>(v.clone())
        {
            calls.push((id.as_str(), t.completion));
        }
    }
    for (id, call) in calls {
        let destination = call
            .call
            .target
            .as_ref()
            .and_then(|name| call.bindings.iter().find(|b| &b.name == name))
            .map_or(id, |b| b.entity_id.as_str());
        if let Some(command) = commands.iter().find(|d| d.name == call.call.capability) {
            let reserved = [
                GAME_FLOW,
                GAME_FLOW_STATE,
                CHARACTER,
                CHARACTER_STATE,
                INTERACTOR,
                INTERACTION_TARGET,
                INTERACTION_PROGRESS,
                INTERACTION_STATE,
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
                reserved.contains(&w.as_str())
                    || (protected.contains(destination) && owned.contains(&w.as_str()))
            }) {
                error(
                    "game_flow_authority",
                    format!("{} declares writes to recipe-owned state", command.name),
                );
            }
        }
    }
    d
}
