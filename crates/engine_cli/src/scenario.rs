//! Transport-independent named-input execution and state assertions.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_core::InputState;
use engine_runtime::Simulation;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioRequest {
    pub path: String,
    #[serde(default)]
    pub mode: ScenarioMode,
    pub ticks: u32,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default)]
    pub actions: Vec<InputState>,
    pub assertions: Vec<Assertion>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScenarioMode {
    #[default]
    Scene,
    Session,
}
fn default_seed() -> u64 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assertion {
    pub path: String,
    pub op: Operator,
    #[serde(default, deserialize_with = "present_value")]
    pub value: Option<Value>,
}
fn present_value<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Eq,
    Lt,
    Lte,
    Gt,
    Gte,
    Exists,
}

pub fn run(project: &Project, request: ScenarioRequest) -> Result<Value, CliError> {
    if request.ticks > 100_000 || request.actions.len() > request.ticks as usize {
        return Err(CliError::new(
            "tick_limit",
            "Scenarios permit at most 100000 ticks and no extra input frames",
            json!({}),
        ));
    }
    validate_assertions(&request.assertions)?;
    for action in &request.actions {
        action
            .validate()
            .map_err(|error| CliError::new("invalid_actions", error, json!({})))?;
    }
    if request.mode == ScenarioMode::Session {
        return run_session(project, request);
    }
    let store = SceneStore::open(&project.scene_path(&request.path)?)?;
    let loaded = store.read_scene()?;
    let scene_revision = loaded.model.revision();
    drop(store);
    let mut simulation =
        Simulation::new(loaded.model, request.seed).map_err(crate::runtime_error)?;
    let mut actions = request.actions.into_iter();
    let mut fault = None;
    for _ in 0..request.ticks {
        if let Err(error) = simulation
            .engine_mut()
            .step(actions.next().unwrap_or_default())
        {
            fault = Some(error);
            break;
        }
    }
    let snapshot = match simulation.engine().snapshot() {
        Ok(snapshot) => wire_value(&snapshot)?,
        Err(error) => {
            fault = Some(error);
            Value::Null
        }
    };
    if fault.is_none() {
        fault = snapshot["fault"].as_str().map(str::to_owned);
    }
    let assertions = evaluate_assertions(&snapshot, &request.assertions, fault.is_some());
    Ok(json!({
        "passed": fault.is_none() && assertions.iter().all(|a| a["passed"] == true),
        "assertions": assertions,
        "tick": simulation.engine().tick(),
        "requested_ticks": request.ticks,
        "seed": request.seed,
        "document_revision": loaded.document_revision,
        "state_hash": snapshot["state_hash"],
        "scene_revision": scene_revision,
        "catalog": simulation.catalog(),
        "fault": fault,
        "snapshot": snapshot
    }))
}

/// Native sessions admit a prepared destination immediately: there is no GPU or
/// audio-device admission stage. The same explicit prepare/activate boundary is
/// used by browser hosts, which may keep the previous scene visible while loading.
fn run_session(project: &Project, request: ScenarioRequest) -> Result<Value, CliError> {
    use engine_runtime::session::WorldSession;

    let world = project.resolve_world(&request.path)?;
    let graph = world.report(&request.path)?;
    let mut session = WorldSession::new(world.bundle, request.seed)
        .map_err(|error| CliError::new(&error.code, error.message, error.details))?;
    let mut fault = None;
    let mut actions = request.actions.into_iter();
    for _ in 0..request.ticks {
        let result = session
            .step(actions.next().unwrap_or_default())
            .and_then(|()| {
                if session.status().pending.is_some() {
                    session.activate_pending()
                } else {
                    Ok(())
                }
            });
        if let Err(error) = result {
            fault = Some(wire_value(&error)?);
            break;
        }
    }
    let snapshot = match session.snapshot() {
        Ok(snapshot) => wire_value(&snapshot)?,
        Err(error) => {
            fault = Some(json!({"code": "session_snapshot_failed", "message": error}));
            Value::Null
        }
    };
    if fault.is_none()
        && let Some(message) = snapshot["active"]["fault"].as_str()
    {
        fault = Some(json!({"code": "runtime_fault", "message": message}));
    }
    let assertions = evaluate_assertions(&snapshot, &request.assertions, fault.is_some());
    Ok(json!({
        "mode": "session",
        "passed": fault.is_none() && assertions.iter().all(|a| a["passed"] == true),
        "assertions": assertions,
        "tick": snapshot["session_tick"],
        "requested_ticks": request.ticks,
        "seed": request.seed,
        "document_revision": graph["document_revision"],
        "world_id": graph["world_id"],
        "world_revision": graph["world_revision"],
        "scenes": graph["scenes"],
        "state_hash": snapshot["state_hash"],
        "catalog": session.active().catalog(),
        "session_status": wire_value(&session.status())?,
        "fault": fault,
        "snapshot": snapshot
    }))
}

pub(crate) fn validate_assertions(assertions: &[Assertion]) -> Result<(), CliError> {
    if assertions.is_empty() || assertions.len() > 128 {
        return Err(CliError::new(
            "assertion_limit",
            "Scenarios require between 1 and 128 assertions",
            json!({}),
        ));
    }
    for assertion in assertions {
        if assertion.path.len() > 4096
            || (!assertion.path.is_empty() && !assertion.path.starts_with('/'))
            || !valid_escapes(&assertion.path)
        {
            return Err(CliError::new(
                "invalid_assertion",
                "Assertion path must be a JSON pointer of at most 4096 bytes",
                json!({"path":assertion.path}),
            ));
        }
        let valid = match assertion.op {
            Operator::Exists => assertion.value.as_ref().is_none_or(Value::is_boolean),
            Operator::Eq => assertion.value.is_some(),
            _ => assertion.value.as_ref().is_some_and(Value::is_number),
        };
        if !valid {
            return Err(CliError::new(
                "invalid_assertion",
                "eq requires a value; numeric comparisons require a number; exists accepts an optional boolean",
                json!({"path":assertion.path,"op":assertion.op}),
            ));
        }
    }
    Ok(())
}

pub(crate) fn evaluate_assertions(
    snapshot: &Value,
    assertions: &[Assertion],
    faulted: bool,
) -> Vec<Value> {
    assertions
        .iter()
        .map(|assertion| {
            let actual = snapshot.pointer(&assertion.path);
            let expected = match assertion.op {
                Operator::Exists => assertion.value.clone().unwrap_or(json!(true)),
                _ => assertion.value.clone().unwrap_or(Value::Null),
            };
            let matches = match assertion.op {
                Operator::Exists => actual.is_some() == expected.as_bool().unwrap(),
                Operator::Eq => actual.is_some_and(|value| semantic_equal(value, &expected)),
                _ => actual
                    .and_then(Value::as_f64)
                    .zip(expected.as_f64())
                    .is_some_and(|(actual, expected)| match assertion.op {
                        Operator::Lt => actual < expected,
                        Operator::Lte => actual <= expected,
                        Operator::Gt => actual > expected,
                        Operator::Gte => actual >= expected,
                        _ => false,
                    }),
            };
            json!({
                "path": assertion.path,
                "op": assertion.op,
                "expected": expected,
                "actual": actual,
                "actual_exists": actual.is_some(),
                "passed": !faulted && matches,
            })
        })
        .collect()
}

fn valid_escapes(path: &str) -> bool {
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

pub fn request_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "path",
            "ticks",
            "assertions"
        ],
        "properties": {
            "mode": {
                "enum": ["scene", "session"],
                "default": "scene",
                "description": "Session mode resolves the complete world graph and activates successful scene transitions between ticks. Assertions address SessionSnapshot; /active contains the current scene's full state."
            },
            "path": {
                "type": "string",
                "description": "Project-relative scene path; session mode requires a world root"
            },
            "ticks": {
                "type": "integer",
                "minimum": 0,
                "maximum": 100000
            },
            "seed": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "default": 1
            },
            "actions": {
                "type": "array",
                "maxItems": 100000,
                "description": "One named input frame per tick; missing frames use no active actions. Names must be registered in runtime_catalog.actions.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["actions"],
                    "properties": {
                        "actions": {
                            "type": "object",
                            "maxProperties": 128,
                            "propertyNames": {
                                "minLength": 1,
                                "maxLength": 96
                            },
                            "additionalProperties": {
                                "type": "number",
                                "minimum": -1,
                                "maximum": 1
                            }
                        }
                    }
                }
            },
            "assertions": {
                "type": "array",
                "minItems": 1,
                "maxItems": 128,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "path",
                        "op"
                    ],
                    "properties": {
                        "path": {
                            "type": "string",
                            "maxLength": 4096,
                            "description": "JSON pointer into generic snapshot, e.g. /scene/entities/<uuid>/components/engine.transform3d@1/translation/1"
                        },
                        "op": {
                            "enum": [
                                "eq",
                                "lt",
                                "lte",
                                "gt",
                                "gte",
                                "exists"
                            ]
                        },
                        "value": {
                        }
                    },
                    "allOf": [
                        {
                            "if": {
                                "properties": {
                                    "op": {
                                        "const": "eq"
                                    }
                                }
                            },
                            "then": {
                                "required": ["value"]
                            }
                        },
                        {
                            "if": {
                                "properties": {
                                    "op": {
                                        "enum": [
                                            "lt",
                                            "lte",
                                            "gt",
                                            "gte"
                                        ]
                                    }
                                }
                            },
                            "then": {
                                "required": ["value"],
                                "properties": {
                                    "value": {
                                        "type": "number"
                                    }
                                }
                            }
                        },
                        {
                            "if": {
                                "properties": {
                                    "op": {
                                        "const": "exists"
                                    }
                                }
                            },
                            "then": {
                                "properties": {
                                    "value": {
                                        "type": "boolean"
                                    }
                                }
                            }
                        }
                    ]
                }
            }
        }
    })
}

// Match the engine's browser-compatible JSON identity: 1 and 1.0 (also
// nested values and signed zero) are equal without introducing an epsilon.
pub(crate) fn semantic_equal(actual: &Value, expected: &Value) -> bool {
    actual == expected
        || engine_core::canonical_hash(actual)
            .ok()
            .zip(engine_core::canonical_hash(expected).ok())
            .is_some_and(|(actual, expected)| actual == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equality_matches_numeric_semantics_recursively_without_tolerance() {
        assert!(semantic_equal(&json!(-2.0), &json!(-2)));
        assert!(semantic_equal(
            &json!({"values":[1.0,-0.0]}),
            &json!({"values":[1,0]})
        ));
        assert!(!semantic_equal(&json!(1.0000001), &json!(1)));
        assert!(!semantic_equal(
            &json!(9_007_199_254_740_993u64),
            &json!(9_007_199_254_740_992u64)
        ));
    }
}
