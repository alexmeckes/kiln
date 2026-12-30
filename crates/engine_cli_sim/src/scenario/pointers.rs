//! Targeted live JSON-pointer evaluation and scenario request schema.
use super::*;

fn unescape_pointer_segment(raw: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !raw.contains('~') {
        return Some(std::borrow::Cow::Borrowed(raw));
    }
    let mut decoded = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            match chars.next() {
                Some('0') => decoded.push('~'),
                Some('1') => decoded.push('/'),
                _ => return None,
            }
        } else {
            decoded.push(c);
        }
    }
    Some(std::borrow::Cow::Owned(decoded))
}

fn split_pointer_head(path: &str) -> Option<(std::borrow::Cow<'_, str>, &str)> {
    let rest = path.strip_prefix('/')?;
    let (raw, tail) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    Some((unescape_pointer_segment(raw)?, tail))
}

fn wire_value_str<T: Serialize + ?Sized>(value: &T) -> Result<Value, String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Static check whether `path` is guaranteed to be handled by targeted live reads
/// without ever requiring a full `snapshot()` materialization.
#[cfg(feature = "full")]
pub fn is_targeted_pointer(is_session: bool, path: &str) -> bool {
    let Some((head, tail)) = split_pointer_head(path) else {
        return false;
    };
    if is_session {
        return match head.as_ref() {
            "world_id"
            | "world_revision"
            | "active_scene"
            | "session_tick"
            | "transition_sequence"
            | "state_hash" => true,
            "active" => is_targeted_pointer(false, tail),
            _ => false,
        };
    }
    match head.as_ref() {
        "tick" | "seed" | "scene_revision" | "state_hash" | "fault" | "events" => true,
        "resources" => split_pointer_head(tail).is_some(),
        "scene" => {
            let Some((field, field_tail)) = split_pointer_head(tail) else {
                return false;
            };
            match field.as_ref() {
                "schema_version" | "id" => true,
                "entities" => {
                    let Some((_, entity_tail)) = split_pointer_head(field_tail) else {
                        return false;
                    };
                    let Some((member, member_tail)) = split_pointer_head(entity_tail) else {
                        return false;
                    };
                    match member.as_ref() {
                        "label" | "parent" => true,
                        "components" => split_pointer_head(member_tail).is_some(),
                        _ => true,
                    }
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Targeted live pointer read against a non-faulted `Engine`.
/// - `Ok(Some(Some(v)))`: pointer exists with value `v`.
/// - `Ok(Some(None))`: pointer does not exist in snapshot.
/// - `Ok(None)`: broad/unsupported pointer; caller must fall back to full `snapshot()`.
pub fn read_engine_pointer(
    engine: &engine_core::Engine,
    state_hash: &mut Option<String>,
    path: &str,
) -> Result<Option<Option<Value>>, String> {
    let Some((head, tail)) = split_pointer_head(path) else {
        return Ok(None);
    };
    match head.as_ref() {
        "tick" => Ok(Some(if tail.is_empty() {
            Some(Value::from(engine.tick()))
        } else {
            None
        })),
        "seed" => Ok(Some(if tail.is_empty() {
            Some(Value::from(engine.seed()))
        } else {
            None
        })),
        "scene_revision" => Ok(Some(if tail.is_empty() {
            Some(Value::String(engine.scene_revision().to_owned()))
        } else {
            None
        })),
        "state_hash" => {
            if !tail.is_empty() {
                return Ok(Some(None));
            }
            if state_hash.is_none() {
                *state_hash = Some(engine.state_hash()?);
            }
            Ok(Some(Some(Value::String(
                state_hash.as_ref().unwrap().clone(),
            ))))
        }
        "fault" => Ok(Some(if tail.is_empty() {
            Some(Value::Null)
        } else {
            None
        })),
        "events" => {
            let events = wire_value_str(engine.world().events())?;
            Ok(Some(events.pointer(tail).cloned()))
        }
        "resources" => {
            let Some((name, sub)) = split_pointer_head(tail) else {
                return Ok(None);
            };
            match engine.world().checked_resource_json(&name) {
                Ok(val) => {
                    let val = wire_value_str(&val)?;
                    Ok(Some(val.pointer(sub).cloned()))
                }
                Err(msg)
                    if msg.starts_with("Unknown resource ")
                        || msg.starts_with("Missing resource ") =>
                {
                    Ok(Some(None))
                }
                Err(other) => Err(other),
            }
        }
        "scene" => {
            let Some((scene_field, scene_tail)) = split_pointer_head(tail) else {
                return Ok(None);
            };
            match scene_field.as_ref() {
                "schema_version" => Ok(Some(if scene_tail.is_empty() {
                    Some(Value::from(1u32))
                } else {
                    None
                })),
                "id" => Ok(Some(if scene_tail.is_empty() {
                    Some(Value::String(engine.world().scene_id().to_owned()))
                } else {
                    None
                })),
                "entities" => {
                    let Some((entity_id, entity_tail)) = split_pointer_head(scene_tail) else {
                        return Ok(None);
                    };
                    if !engine.world().contains(&entity_id) {
                        return Ok(Some(None));
                    }
                    let Some((member, member_tail)) = split_pointer_head(entity_tail) else {
                        return Ok(None);
                    };
                    match member.as_ref() {
                        "label" => Ok(Some(if member_tail.is_empty() {
                            engine
                                .world()
                                .label(&entity_id)
                                .map(|s| Value::String(s.to_owned()))
                        } else {
                            None
                        })),
                        "parent" => Ok(Some(if member_tail.is_empty() {
                            Some(
                                engine
                                    .world()
                                    .parent(&entity_id)
                                    .map_or(Value::Null, |p| Value::String(p.to_owned())),
                            )
                        } else {
                            None
                        })),
                        "components" => {
                            let Some((comp_name, comp_tail)) = split_pointer_head(member_tail)
                            else {
                                return Ok(None);
                            };
                            match engine.world().component_json(&entity_id, &comp_name) {
                                Ok(Some(val)) => {
                                    let val = wire_value_str(&val)?;
                                    Ok(Some(val.pointer(comp_tail).cloned()))
                                }
                                Ok(None) => Ok(Some(None)),
                                Err(msg)
                                    if msg.starts_with("Unknown component ")
                                        || msg.starts_with("Unknown entity ") =>
                                {
                                    Ok(Some(None))
                                }
                                Err(other) => Err(other),
                            }
                        }
                        _ => Ok(Some(None)),
                    }
                }
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

/// Targeted live pointer read against a non-faulted `WorldSession`.
pub fn read_session_pointer(
    session: &engine_runtime::session::WorldSession,
    session_state_hash: &mut Option<String>,
    active_state_hash: &mut Option<String>,
    path: &str,
) -> Result<Option<Option<Value>>, String> {
    let Some((head, tail)) = split_pointer_head(path) else {
        return Ok(None);
    };
    let status = session.status();
    match head.as_ref() {
        "world_id" => Ok(Some(if tail.is_empty() {
            Some(Value::String(status.world_id))
        } else {
            None
        })),
        "world_revision" => Ok(Some(if tail.is_empty() {
            Some(Value::String(status.world_revision))
        } else {
            None
        })),
        "active_scene" => Ok(Some(if tail.is_empty() {
            Some(Value::String(status.active_scene))
        } else {
            None
        })),
        "session_tick" => Ok(Some(if tail.is_empty() {
            Some(Value::from(status.session_tick))
        } else {
            None
        })),
        "transition_sequence" => Ok(Some(if tail.is_empty() {
            Some(Value::from(status.transition_sequence))
        } else {
            None
        })),
        "state_hash" => {
            if !tail.is_empty() {
                return Ok(Some(None));
            }
            if session_state_hash.is_none() {
                *session_state_hash = Some(session.state_hash()?);
            }
            Ok(Some(Some(Value::String(
                session_state_hash.as_ref().unwrap().clone(),
            ))))
        }
        "active" => read_engine_pointer(session.active().engine(), active_state_hash, tail),
        _ => Ok(None),
    }
}

pub(super) fn valid_escapes(path: &str) -> bool {
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

#[cfg(feature = "full")]
pub fn request_schema() -> Value {
    let mut actions = engine_cli_core::input_frames_schema(100_000);
    actions["description"] = json!(
        "One input frame per tick, or hold repeats its actions for 1..100000 ticks. Messages deliver only on the first held tick. Expanded input is limited to 100000 frames and 16 MiB. Missing frames are neutral; names must be registered."
    );
    actions["items"]["properties"]["hold"] =
        json!({"type":"integer","minimum":1,"maximum":100000,"default":1});
    let assertions_schema = json!({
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
                        "ne",
                        "lt",
                        "lte",
                        "gt",
                        "gte",
                        "exists",
                        "contains"
                    ]
                },
                "value": {
                },
                "other": {
                    "type": "string",
                    "maxLength": 4096,
                    "description": "Optional second JSON pointer in the same snapshot to compare against instead of a literal value (supported for eq, ne, lt, lte, gt, gte, contains)."
                },
                "numeric": {
                    "enum": ["big"],
                    "description": "Compare as engine.bignum@1 values (eq, ne, lt, lte, gt, gte). The operand is a value string like 1.5e300 (at most 64 characters, within BigNum range), a non-negative number, or an other JSON pointer."
                }
            },
            "allOf": [
                {
                    "if": {
                        "properties": {
                            "op": {
                                "enum": ["eq", "ne", "contains"]
                            }
                        }
                    },
                    "then": {
                        "oneOf": [
                            {"required": ["value"]},
                            {"required": ["other"]}
                        ]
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
                        },
                        "not": {"required": ["numeric"]}
                    },
                    "then": {
                        "oneOf": [
                            {
                                "required": ["value"],
                                "properties": {
                                    "value": {
                                        "type": "number"
                                    }
                                }
                            },
                            {
                                "required": ["other"]
                            }
                        ]
                    }
                },
                {
                    "if": {"required": ["numeric"]},
                    "then": {
                        "properties": {
                            "op": {"enum": ["eq", "ne", "lt", "lte", "gt", "gte"]}
                        },
                        "oneOf": [
                            {
                                "required": ["value"],
                                "properties": {
                                    "value": {"oneOf": [
                                        {"type": "string", "maxLength": 64, "pattern": "^[0-9]+(\\.[0-9]+)?([eE][+-]?[0-9]+)?$"},
                                        {"type": "number", "minimum": 0}
                                    ]}
                                }
                            },
                            {
                                "required": ["other"]
                            }
                        ]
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
                        "not": {"required": ["other"]},
                        "properties": {
                            "value": {
                                "type": "boolean"
                            }
                        }
                    }
                }
            ]
        }
    });
    let mut schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "path",
            "ticks",
            "assertions"
        ],
        "properties": {
            "response": {"description":"Output selection only. Omit or use full for complete replay/parity evidence. Compact is bounded to 64 KiB encoded JSON with explicit omissions.","oneOf":[
                {"type":"object","additionalProperties":false,"required":["mode"],"properties":{"mode":{"const":"full"}}},
                {"type":"object","additionalProperties":false,"required":["mode"],"properties":{"mode":{"const":"compact"},"paths":{"type":"array","maxItems":32,"items":{"type":"string","maxLength":1024,"description":"JSON pointer into final snapshot; UTF-8 byte limit 1024"}}}}
            ]},
            "playtest": {"type":"object","additionalProperties":false,"properties":{
                "checkpoint":{"type":"object","description":"Optional complete compatible checkpoint; omit for fresh startup regression."},
                "hashes":{"type":"array","maxItems":3601,"items":{"type":"string","pattern":"^[a-fA-F0-9]{64}$"},"description":"Optional exact state hashes after controls at every input boundary; omit for assertion-based regression."},
                "pauses":{"type":"array","maxItems":256,"items":{"type":"object","additionalProperties":false,"required":["at","paused"],"properties":{"at":{"type":"integer","minimum":0,"maximum":3600},"paused":{"type":"boolean"}}}}
            }},
            "checkpoint_at": {"type":"integer","minimum":0,"maximum":100000,"description":"Optional input-frame boundary (0..ticks) for serialized native save/restore and exact continuation. Result includes continuation.save and restored_snapshot. Paused input frames need not advance the simulation clock."},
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
            "device_inputs": {
                "type":"array", "maxItems":100000,
                "description":"Alternative to actions; each sample is mapped by the current world InputMaps at its tick. Missing frames are neutral. Holds retain keys/buttons/axes/positions but deliver mouse_delta and wheel only once. Expanded limit: 100000 frames and 16 MiB; each sample at most 64 KiB. Cannot combine with playtest.",
                "items":{"type":"object","additionalProperties":false,"required":["sample"],"properties":{
                    "hold":{"type":"integer","minimum":1,"maximum":100000,"default":1},
                    "sample":{"type":"object","additionalProperties":false,"properties":{
                        "keys":{"type":"array","maxItems":256,"items":{"type":"string","maxLength":64}},
                        "mouse_buttons":{"type":"array","maxItems":8,"items":{"type":"integer","minimum":0,"maximum":7}},
                        "mouse_delta":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":-10000,"maximum":10000}},
                        "wheel":{"type":"number","minimum":-10000,"maximum":10000},
                        "pointer_world":{"description":"Optional world XY point; finite coordinates within ±10000."},
                        "pointer_ray":{"description":"Optional recorded world ray: bounded origin and unit direction; see pointer-input.md."},
                        "gamepads":{"type":"array","maxItems":8,"description":"Bounded InputSample gamepad buttons (32) and axes (16)."}
                    }}
                }}
            },
            "actions": actions,
            "assertions": assertions_schema
        }
    });
    let mut assertions = schema["properties"]["assertions"].clone();
    schema["properties"]["invariants"] = invariants::schema(&assertions["items"]);
    assertions["items"]["properties"]["path"]["description"] = json!(
        "JSON pointer into the complete live UI layout report, e.g. /elements/<uuid>/text/plain_text, /elements/<uuid>/visible, /elements/<uuid>/clip or /elements/<uuid>/interactive"
    );
    schema["properties"]["ui_observations"] = ui::request_schema(assertions);
    schema["properties"]["platform"] = platform::schema();
    schema
}
