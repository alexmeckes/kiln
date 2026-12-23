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
    let include_metadata = json!({"type":"boolean","default":true,"description":"Include static limits metadata in the response envelope; set false to omit prose"});
    let name = json!({"type":"string","minLength":1,"maxLength":256,"description":"Exact registered name, at most 256 UTF-8 bytes without control characters"});
    let pointer = json!({"type":"string","maxLength":1024,"default":"","pattern":"^(?:|/(?:[^~]|~[01])*)$","description":"Descriptor-relative RFC 6901 pointer; empty selects the complete descriptor; at most 1024 UTF-8 bytes"});
    let get_item = json!({
        "type":"object","additionalProperties":false,"required":["kind","name"],
        "properties":{"kind":kind.clone(),"name":name.clone(),"pointer":pointer.clone()}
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
                    "cursor":nullable(cursor),
                    "include_metadata":nullable(include_metadata.clone())
                }
            },
            {
                "type":"object","additionalProperties":false,"required":["operation","kind","name"],
                "properties":{
                    "operation":{"const":"get"},
                    "kind":kind,
                    "name":name,
                    "pointer":pointer,
                    "catalog_revision":nullable(hash.clone()),
                    "include_metadata":nullable(include_metadata.clone())
                }
            },
            {
                "type":"object","additionalProperties":false,"required":["operation","items"],
                "properties":{
                    "operation":{"const":"get_many"},
                    "items":{"type":"array","minItems":1,"maxItems":16,"items":get_item},
                    "catalog_revision":nullable(hash),
                    "include_metadata":nullable(include_metadata)
                }
            }
        ]
    })
}

fn nullable(schema: Value) -> Value {
    json!({"anyOf":[schema,{"type":"null"}]})
}
