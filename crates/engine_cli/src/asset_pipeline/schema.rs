use serde_json::{Value, json};

pub fn request_schema() -> Value {
    let hash = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
    let uuid = json!({"type":"string","format":"uuid"});
    let string = json!({"type":"string","maxLength":1024});
    let binding = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","scene","entity_id","component","field"],"properties":{
            "kind":{"const":"reference"},"scene":string,"entity_id":uuid,"component":string,"field":{"type":"string","description":"Exact component-relative JSON pointer from inspected dependencies"}}},
        {"type":"object","additionalProperties":false,"required":["kind","scene","root_id"],"properties":{
            "kind":{"const":"character"},"scene":string,"root_id":uuid}}
    ]});
    let importer = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"copy"}}},
        {"type":"object","additionalProperties":false,"required":["kind","clips"],"properties":{
            "kind":{"const":"character"},"clips":{"type":"object","minProperties":1,"maxProperties":32,"additionalProperties":{
                "type":"object","additionalProperties":false,"required":["source"],"properties":{"source":{"type":["string","null"]},"looped":{"type":"boolean"}}}},
            "autoplay":{"type":["string","null"]}}}
    ]});
    let preparation = json!({"type":"object","additionalProperties":false,"required":["path","expected_revision","source_hash"],"properties":{
        "path":{"type":"string","description":"Canonical asset-sources/*.asset.json path"},"expected_revision":{"anyOf":[hash,{"type":"null"}]},"source_hash":hash,"include_candidates":{"type":"boolean","default":false,"description":"Include complete candidate scenes and generated baselines"},
        "query_observation":{"anyOf":[crate::query::observation_schema(),{"type":"null"}],"description":"Original project query observation used to choose bindings; stale inventory or catalogs reject preparation and publication"},
        "track":{"type":["object","null"],"additionalProperties":false,"required":["id","label","source_path","asset_id","importer","bindings"],"properties":{
            "id":uuid,"label":{"type":"string","maxLength":128},"source_path":string,"asset_id":hash,"importer":importer,
            "bindings":{"type":"array","minItems":1,"maxItems":256,"items":binding}}}
    }});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation"],"properties":{
            "operation":{"const":"inspect"},"path":{"type":["string","null"]},"source_path":{"type":["string","null"]},"include_generated":{"type":"boolean","default":false}}},
        {"type":"object","additionalProperties":false,"required":["operation","request"],"properties":{
            "operation":{"const":"prepare"},"request":preparation}},
        {"type":"object","additionalProperties":false,"required":["operation","request_id","request","preparation_hash"],"properties":{
            "operation":{"const":"apply"},"request_id":{"type":"string","minLength":1,"maxLength":256},"request":preparation,"preparation_hash":hash}}
    ],"description":"Inspect declared component asset dependencies, prepare tracked-source three-way reimport, or publish its original reviewed hash. Initial adoption requires track and an explicit null recipe revision. Existing recipes omit track. Query-derived bindings may pin query_observation. All operations require a fresh selected build. Undo/status/recovery use engine_transact."})
}
