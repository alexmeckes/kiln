//! Opt-in authored arena schema; never installed by the generic model registry.
use engine_model::validation_helpers::{check_integer, check_number, parse_component};
use engine_model::*;
use serde::Deserialize;
use serde_json::{Value, json};
pub const PLAYER: &str = "game.player@1";
pub const PICKUP: &str = "game.pickup@1";
pub const ENEMY: &str = "game.enemy@1";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Player {
    speed: f64,
    dash_speed: f64,
    dash_ticks: u32,
    cooldown_ticks: u32,
    health: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pickup {
    amount: u32,
    respawn_ticks: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enemy {
    speed: f64,
    damage: u32,
}

fn arena_catalog() -> Value {
    json!({"components":{
                PLAYER: {
                    "description":"Controllable player with tick-based dash and cooldown.",
                    "requires":[TRANSFORM,SHAPE,BODY], "body_kind":"dynamic",
                    "exclusive_with":[PICKUP,ENEMY],
                    "constraints":["dash_speed >= speed", "cooldown_ticks >= dash_ticks"],
                    "fields": {
                        "speed":{"type":"number", "minimum":0.001, "maximum":100, "finite":true, "units":"meters/second"},
                        "dash_speed":{"type":"number", "minimum":0.001, "maximum":100, "finite":true, "units":"meters/second"},
                        "dash_ticks":{"type":"integer", "minimum":1, "maximum":600},
                        "cooldown_ticks":{"type":"integer", "minimum":1, "maximum":36000},
                        "health":{"type":"integer", "minimum":1, "maximum":10000}
                    }
                },
                PICKUP: {
                    "description":"Collectible reward; zero respawn_ticks means no respawn.",
                    "requires":[TRANSFORM,SHAPE,BODY], "body_kind":"dynamic",
                    "exclusive_with":[PLAYER,ENEMY],
                    "fields": {
                        "amount":{"type":"integer", "minimum":1, "maximum":10000},
                        "respawn_ticks":{"type":"integer", "minimum":0, "maximum":36000}
                    }
                },
                ENEMY: {
                    "description":"Moving enemy; contact damage is a positive integer.",
                    "requires":[TRANSFORM,SHAPE,BODY], "body_kind":"dynamic",
                    "exclusive_with":[PLAYER,PICKUP],
                    "fields": {
                        "speed":{"type":"number", "minimum":0.001, "maximum":100, "finite":true, "units":"meters/second"},
                        "damage":{"type":"integer", "minimum":1, "maximum":10000}
                    }
                }
    }})
}

fn validate_legacy_component(
    kind: &str,
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match kind {
        PLAYER => {
            if let Some(component) = parse_component::<Player>(value, path, diagnostics) {
                check_number(
                    component.speed,
                    0.001,
                    100.0,
                    format_args!("{path}/speed"),
                    diagnostics,
                );
                check_number(
                    component.dash_speed,
                    0.001,
                    100.0,
                    format_args!("{path}/dash_speed"),
                    diagnostics,
                );
                if component.dash_speed < component.speed {
                    diagnostics.push(Diagnostic::new(
                        "invalid_dash_speed",
                        format!("{path}/dash_speed"),
                        "Dash speed must be at least movement speed.",
                    ));
                }
                check_integer(
                    component.dash_ticks,
                    1,
                    600,
                    format_args!("{path}/dash_ticks"),
                    diagnostics,
                );
                check_integer(
                    component.cooldown_ticks,
                    1,
                    36_000,
                    format_args!("{path}/cooldown_ticks"),
                    diagnostics,
                );
                check_integer(
                    component.health,
                    1,
                    10_000,
                    format_args!("{path}/health"),
                    diagnostics,
                );
                if component.cooldown_ticks < component.dash_ticks {
                    diagnostics.push(Diagnostic::new(
                        "invalid_cooldown",
                        format!("{path}/cooldown_ticks"),
                        "Cooldown must be at least the dash duration.",
                    ));
                }
            }
        }
        PICKUP => {
            if let Some(component) = parse_component::<Pickup>(value, path, diagnostics) {
                check_integer(
                    component.amount,
                    1,
                    10_000,
                    format_args!("{path}/amount"),
                    diagnostics,
                );
                check_integer(
                    component.respawn_ticks,
                    0,
                    36_000,
                    format_args!("{path}/respawn_ticks"),
                    diagnostics,
                );
            }
        }
        ENEMY => {
            if let Some(component) = parse_component::<Enemy>(value, path, diagnostics) {
                check_number(
                    component.speed,
                    0.001,
                    100.0,
                    format_args!("{path}/speed"),
                    diagnostics,
                );
                check_integer(
                    component.damage,
                    1,
                    10_000,
                    format_args!("{path}/damage"),
                    diagnostics,
                );
            }
        }
        _ => unreachable!("Only registered arena types reach this validator"),
    }
}
/// Compatibility catalog for the bundled arena and existing scene tools.
/// EngineBuilder uses builtin_registry and plugins register additional types.
pub fn default_registry() -> ComponentRegistry {
    let mut registry = builtin_registry();
    let catalog = arena_catalog();
    for kind in [PLAYER, PICKUP, ENEMY] {
        registry
            .register_raw(
                kind,
                catalog["components"][kind].clone(),
                move |value, path| {
                    let mut diagnostics = Vec::new();
                    validate_legacy_component(kind, value, path, &mut diagnostics);
                    diagnostics
                },
            )
            .unwrap();
    }
    registry
        .register_scene_validator("game.arena.rules@1", arena_scene_rules)
        .unwrap();
    crate::physics_authoring::register(&mut registry);
    registry
}

pub fn arena_scene_rules(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut players = 0;
    for (id, entity) in &scene.entities {
        let markers = [PLAYER, PICKUP, ENEMY]
            .iter()
            .filter(|kind| entity.components.contains_key(**kind))
            .count();
        let path = format!(
            "/entities/{}/components",
            id.replace('~', "~0").replace('/', "~1")
        );
        if entity.components.contains_key(PLAYER) {
            players += 1;
        }
        if markers > 1 {
            diagnostics.push(Diagnostic::new(
                "conflicting_markers",
                &path,
                "Only one arena gameplay marker is permitted per entity.",
            ));
        }
        if markers > 0
            && entity
                .components
                .get(BODY)
                .is_some_and(|body| body["kind"] != "dynamic")
        {
            diagnostics.push(Diagnostic::new(
                "dynamic_body_required",
                format!("{path}/{BODY}/kind"),
                "Arena actors require dynamic bodies.",
            ));
        }
    }
    if players > 1 {
        diagnostics.push(Diagnostic::new(
            "multiple_players",
            "/entities",
            "At most one arena player is supported.",
        ));
    }
    diagnostics
}

pub fn schema_catalog() -> Value {
    default_registry().catalog()
}

pub fn sample_scene() -> Scene {
    parse_scene(include_str!("../../../examples/arena.scene.json"))
        .expect("The bundled arena fixture must pass engine_model validation")
}

pub fn parse_scene(text: &str) -> Result<Scene, Vec<Diagnostic>> {
    Scene::from_json_with_registry(text, &default_registry())
}
