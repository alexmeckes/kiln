use serde_json::{Value, json};

pub fn observation_schema() -> Value {
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    json!({"type":"object","additionalProperties":false,
        "required":["project_id","inventory_hash","validation_catalog","runtime_catalog"],
        "properties":{"project_id":hash,"inventory_hash":hash,"validation_catalog":hash,"runtime_catalog":hash}})
}

pub fn request_schema() -> Value {
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let pointer = json!({"type":"string","minLength":1,"maxLength":1024,
        "pattern":"^/(?:[^~]|~[01])*$","description":"Entity-relative JSON pointer; escape ~ as ~0 and / as ~1. Empty root pointers are not accepted."});
    let cursor = json!({"anyOf":[{"type":"null"},{"type":"object","additionalProperties":false,
        "required":["observation","query_hash","offset"],"properties":{
            "observation":observation_schema(),"query_hash":hash,"offset":{"type":"integer","minimum":0,"maximum":9007199254740991_u64}}}]});
    let limit = json!({"type":"integer","minimum":1,"maximum":100,"default":25});
    let predicate = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["path","op","value"],
            "properties":{"path":pointer,"op":{"const":"eq"},"value":{}}},
        {"type":"object","additionalProperties":false,"required":["path","op"],
            "properties":{"path":pointer,"op":{"const":"exists"}}}
    ]});
    let filter = json!({"type":"object","additionalProperties":false,"properties":{
        "paths":{"type":"array","maxItems":64,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":1024},"description":"Exact canonical project-relative scene or prefab paths; omitted or empty selects both kinds."},
        "document_kind":{"enum":["scene","prefab",null]},
        "components":{"type":"array","maxItems":16,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":128},"description":"All-of registered component type names."},
        "predicates":{"type":"array","maxItems":16,"items":predicate,"description":"All predicates must match. Equality uses exact engine semantic numeric canonicalization; missing differs from null."}
    }});
    let include_metadata = json!({"anyOf":[{"type":"boolean","default":true},{"type":"null"}],"description":"Include static coverage and limits metadata in the response; set false to omit prose."});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation"],"properties":{
            "operation":{"const":"entities"},"filter":filter,
            "fields":{"type":"array","maxItems":32,"uniqueItems":true,"items":pointer},"limit":limit,"cursor":cursor,"include_metadata":include_metadata.clone()}},
        {"type":"object","additionalProperties":false,"required":["operation","asset_id"],"properties":{
            "operation":{"const":"asset_consumers"},"asset_id":hash,"limit":limit,"cursor":cursor,"include_metadata":include_metadata.clone()}},
        {"type":"object","additionalProperties":false,"required":["operation","observation"],"properties":{
            "operation":{"const":"guards"},"observation":observation_schema(),"include_metadata":include_metadata}}
    ],"description":"Read-only bounded queries over every discovered authored scene and prefab. Recipes guard the inventory but do not supply entity rows. No startup, simulation stepping, project build or persistent index. Reuse the original observation for query-derived writes; guards rechecks it and returns the complete transaction read set."})
}
