//! Discoverable operation schemas and hard limits for coding agents.
use serde_json::{Value, json};
pub fn limits() -> Value {
    json!({
        "sessions": 32,
        "ticks_per_session": 10000,
        "timeout_ms": [100,10000],
        "reply_bytes": 65536,
        "session_bytes": 134217728,
        "world_bytes": 67108864,
        "trace_ticks": 128,
        "checkpoints": 8,
        "mutation_receipts": 256,
        "query_entities": 100,
        "query_paths": 32
    })
}
pub fn request_schema() -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let uint = json!({"type":"integer","minimum":0});
    let timeout = json!({"type":"integer","minimum":100,"maximum":10000,"default":5000});
    let strings = json!({"type":"array","maxItems":32,"items":{"type":"string","maxLength":1024}});
    let control = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["session_id","token","generation","expected_tick","request_id"],
        "properties": {
            "session_id": id,
            "token": id,
            "generation": uint,
            "expected_tick": uint,
            "request_id": id
        }
    });
    let scenario = crate::scenario::request_schema();
    let mut variants = Vec::new();
    let mut add = |name: &str, mut properties: Value, required: &[&str]| {
        properties["operation"] = json!({"const":name});
        let required: Vec<_> = std::iter::once("operation")
            .chain(required.iter().copied())
            .collect();
        variants.push(json!({"type":"object","additionalProperties":false,"required":required,"properties":properties}));
    };
    add(
        "start",
        json!({
            "request_id": id,
            "mode": {"enum":["scene","session"],"default":"scene"},
            "path": {
                "type": "string"
            },
            "seed": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "default": 1
            },
            "timeout_ms": timeout
        }),
        &["request_id", "path"],
    );
    add("list", json!({}), &[]);
    for op in ["status", "bundle"] {
        add(op, json!({"session_id":id}), &["session_id"]);
    }
    add(
        "step",
        json!({
            "control": control,
            "ticks": {
                "type": "integer",
                "minimum": 1,
                "maximum": 10000
            },
            "actions": scenario["properties"]["actions"],
            "assertions": scenario["properties"]["assertions"],
            "watch": strings,
            "timeout_ms": timeout
        }),
        &["control", "ticks"],
    );
    add(
        "query",
        json!({
            "session_id": id,
            "generation": uint,
            "tick": uint,
            "after": id,
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 100,
                "default": 25
            },
            "components": strings,
            "paths": strings
        }),
        &["session_id", "generation", "tick"],
    );
    add(
        "trace",
        json!({
            "session_id": id,
            "generation": uint,
            "after_tick": uint,
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 100,
                "default": 25
            }
        }),
        &["session_id", "generation"],
    );
    for op in ["checkpoint", "restore"] {
        add(
            op,
            json!({"control":control,"name":{"type":"string","minLength":1,"maxLength":64}}),
            &["control", "name"],
        );
    }
    add(
        "replay",
        json!({"session_id":id,"timeout_ms":timeout}),
        &["session_id"],
    );
    add("stop", json!({"control":control}), &["control"]);
    json!({
        "oneOf": variants,
        "description": "Isolated paused experiments. Mutations require the start receipt's controller token, observed generation/tick, and a fresh UUID request ID; exact retries reuse the complete request."
    })
}
