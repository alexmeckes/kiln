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
        "query_paths": 32,
        "system_watch_selectors": 32,
        "system_watch_pointer_bytes": 512,
        "system_watch_value_bytes": [1, 16384],
        "system_watch_trace_bytes": [1024, 262144]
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
    let pointer = json!({"type":"string","maxLength":512,"default":"","description":"JSON pointer relative to the selected typed value; empty selects the complete value."});
    let name = json!({"type":"string","minLength":1,"maxLength":128});
    let system_watch = json!({
        "type":"object","additionalProperties":false,"required":["selectors"],
        "properties":{
            "selectors":{"type":"array","minItems":1,"maxItems":32,"items":{"oneOf":[
                {"type":"object","additionalProperties":false,"required":["kind","entity","component"],"properties":{"kind":{"const":"component"},"entity":id,"component":name,"pointer":pointer}},
                {"type":"object","additionalProperties":false,"required":["kind","resource"],"properties":{"kind":{"const":"resource"},"resource":name,"pointer":pointer}}
            ]}},
            "max_value_bytes":{"type":"integer","minimum":1,"maximum":16384,"default":4096},
            "max_trace_bytes":{"type":"integer","minimum":1024,"maximum":262144,"default":65536}
        },
        "description":"Opt-in selected typed-state observations immediately around scheduled callbacks. Missing/error/truncated values and omitted system observations are explicit. Does not prove every write or causality; the complete tick reply remains bounded to 64 KiB."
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
            "actions": engine_cli_core::input_frames_schema(super::types::MAX_TICKS),
            "assertions": scenario["properties"]["assertions"],
            "watch": strings,
            "system_watch": system_watch,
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
        "read",
        json!({
            "session_id": id,
            "generation": uint,
            "tick": uint,
            "paths": {
                "type": "array",
                "minItems": 1,
                "maxItems": 32,
                "items": {"type": "string", "maxLength": 1024}
            }
        }),
        &["session_id", "generation", "tick", "paths"],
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
    add(
        "explain",
        json!({
            "session_id": id,
            "tick": uint,
            "pointer": {
                "type": "string",
                "minLength": 1,
                "maxLength": 1024,
                "description": "RFC 6901 snapshot JSON pointer (e.g. /resources/... or /scene/entities/<uuid>/components/...)"
            },
            "lookback": {
                "type": "integer",
                "minimum": 0,
                "maximum": 10000,
                "default": 120
            },
            "depth": {
                "type": "integer",
                "minimum": 1,
                "maximum": 8,
                "default": 2
            },
            "timeout_ms": timeout
        }),
        &["session_id", "pointer"],
    );
    add("stop", json!({"control":control}), &["control"]);
    json!({
        "oneOf": variants,
        "description": "Isolated paused experiments. Mutations require the start receipt's controller token, observed generation/tick, and a fresh UUID request ID; exact retries reuse the complete request."
    })
}
