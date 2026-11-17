use serde_json::{Value, json};

pub fn request_schema() -> Value {
    let kind = json!({"type":"string","enum":[
        "component","resource","action","system","startup","operation","recipe","numeric_type","host_channel","extension"
    ]});
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let cursor = json!({
        "type":"object","additionalProperties":false,
        "required":["catalog_revision","selection_hash","offset"],
        "properties":{
            "catalog_revision":hash,"selection_hash":hash,
            "offset":{"type":"integer","minimum":0,"maximum":9007199254740991_u64}
        }
    });
    json!({
        "oneOf":[
            {
                "type":"object","additionalProperties":false,"required":["operation"],
                "properties":{
                    "operation":{"const":"list"},
                    "kind":nullable(kind.clone()),
                    "search":nullable(json!({"type":"string","maxLength":128,"description":"At most 128 UTF-8 bytes without control characters; case-insensitive substring of name or description"})),
                    "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
                    "cursor":nullable(cursor)
                }
            },
            {
                "type":"object","additionalProperties":false,"required":["operation","kind","name"],
                "properties":{
                    "operation":{"const":"get"},
                    "kind":kind,
                    "name":{"type":"string","minLength":1,"maxLength":256,"description":"Exact registered name, at most 256 UTF-8 bytes without control characters"},
                    "pointer":{"type":"string","maxLength":1024,"default":"","pattern":"^(?:|/(?:[^~]|~[01])*)$","description":"Descriptor-relative RFC 6901 pointer; empty selects the complete descriptor; at most 1024 UTF-8 bytes"},
                    "catalog_revision":nullable(hash)
                }
            }
        ]
    })
}

fn nullable(schema: Value) -> Value {
    json!({"anyOf":[schema,{"type":"null"}]})
}
