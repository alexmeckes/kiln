//! Compatibility-only physics authoring validation for `default_registry`.
//! Runtime PhysicsPlugin registers its own richer types through EngineBuilder.
use engine_model::validation_helpers::{check_number, parse_component};
use engine_model::{BODY, ComponentRegistry, Diagnostic, Scene, TRANSFORM};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
// Preserve the serde type name used in malformed-input diagnostics.
struct Rigid {
    kind: String,
    mass: f64,
    restitution: f64,
    friction: f64,
    velocity: [f64; 3],
    gravity_scale: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collider {
    shape: String,
    #[serde(rename = "sensor")]
    _sensor: bool,
}

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry
        .register_raw(
            "engine.rigid_body@1",
            json!({
                "requires": [
                    TRANSFORM,
                    "engine.collider@1"
                ],
                "fields": {
                    "kind": {
                        "type": "string",
                        "enum": [
                            "dynamic",
                            "fixed",
                            "kinematic"
                        ]
                    },
                    "mass": {
                        "type": "number",
                        "minimum": 0.001,
                        "maximum": 100000
                    },
                    "restitution": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 1
                    },
                    "friction": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 10
                    },
                    "velocity": {
                        "type": "number_array",
                        "length": 3,
                        "minimum": -1000,
                        "maximum": 1000
                    },
                    "gravity_scale": {
                        "type": "number",
                        "minimum": -10,
                        "maximum": 10
                    }
                }
            }),
            validate_rigid_body,
        )
        .unwrap();
    registry
        .register_raw(
            "engine.collider@1",
            json!({
                "requires": [
                    TRANSFORM,
                    "engine.rigid_body@1"
                ],
                "fields": {
                    "shape": {
                        "type": "string",
                        "enum": [
                            "box",
                            "sphere"
                        ]
                    },
                    "sensor": {
                        "type": "boolean"
                    }
                }
            }),
            validate_collider,
        )
        .unwrap();
    registry
        .register_scene_validator("engine.physics.authoring@1", validate_scene)
        .unwrap();
}

fn validate_rigid_body(value: &Value, path: &str) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if let Some(body) = parse_component::<Rigid>(value, path, &mut diagnostics) {
        if !["dynamic", "fixed", "kinematic"].contains(&body.kind.as_str()) {
            diagnostics.push(Diagnostic::new(
                "invalid_component",
                format!("{path}/kind"),
                "Expected dynamic, fixed, or kinematic.",
            ));
        }
        // Keep diagnostic order and lazy path formatting identical to the public contract.
        check_number(
            body.mass,
            0.001,
            100000.,
            format_args!("{path}/mass"),
            &mut diagnostics,
        );
        check_number(
            body.restitution,
            0.,
            1.,
            format_args!("{path}/restitution"),
            &mut diagnostics,
        );
        check_number(
            body.friction,
            0.,
            10.,
            format_args!("{path}/friction"),
            &mut diagnostics,
        );
        check_number(
            body.gravity_scale,
            -10.,
            10.,
            format_args!("{path}/gravity_scale"),
            &mut diagnostics,
        );
        for (index, speed) in body.velocity.iter().enumerate() {
            check_number(
                *speed,
                -1000.,
                1000.,
                format_args!("{path}/velocity/{index}"),
                &mut diagnostics,
            );
        }
    }
    diagnostics
}

fn validate_collider(value: &Value, path: &str) -> Vec<Diagnostic> {
    match serde_json::from_value::<Collider>(value.clone()) {
        Ok(collider) if ["box", "sphere"].contains(&collider.shape.as_str()) => Vec::new(),
        _ => vec![Diagnostic::new(
            "invalid_component",
            path,
            "Collider requires box/sphere shape and boolean sensor.",
        )],
    }
}

fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut body_count = 0;
    for (id, entity) in &scene.entities {
        if entity.components.contains_key("engine.rigid_body@1") {
            body_count += 1;
            if entity.components.contains_key(BODY) {
                diagnostics.push(Diagnostic::new(
                    "physics_authority_conflict",
                    format!("/entities/{id}/components"),
                    "An entity cannot use both engine.body@1 and engine.rigid_body@1 simulation authorities.",
                ));
            }
            let mut current = entity.parent.as_deref();
            let mut visited = BTreeSet::new();
            while let Some(parent) = current {
                if !visited.insert(parent) {
                    break;
                }
                let Some(ancestor) = scene.entities.get(parent) else {
                    break;
                };
                if ancestor.components.contains_key("engine.rigid_body@1") {
                    diagnostics.push(Diagnostic::new(
                        "invalid_physics_parent",
                        format!("/entities/{id}/parent"),
                        "Rigid bodies may have nonphysical parents but cannot be descendants of another rigid body.",
                    ));
                    break;
                }
                current = ancestor.parent.as_deref();
            }
        }
    }
    if body_count > 2048 {
        diagnostics.push(Diagnostic::new(
            "physics_body_limit",
            "/entities",
            "At most2048 rigid bodies are supported.",
        ));
    }
    diagnostics
}
