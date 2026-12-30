use serde_json::{Value, json};

pub fn request_schema() -> Value {
    let mut history = crate::scenario::request_schema();
    history["properties"]["mode"] = json!({"const":"scene"});
    let search = crate::scenario::explore::request_schema();
    let target = json!({"type":"object","additionalProperties":false,"required":["entity","component","pointer"],"properties":{
        "entity":{"type":"string","format":"uuid"},"component":{"type":"string","minLength":1,"maxLength":256},
        "pointer":{"type":"string","pattern":"^/","maxLength":512}
    }});
    let mut plan = json!({"type":"object","additionalProperties":false,"properties":{
        "declared":{"type":"boolean","default":true},
        "probes":{"type":"integer","minimum":0,"maximum":8,"default":4,
            "description":"Extra fixed-seed tapes for eligible declared invariants. Zero disables sampling."},
        "checks":{"type":"array","maxItems":16,"items":search},
        "preview_repair":target,
        "visual":super::visual::schema()
    }});
    plan["properties"]["preview_repair"]["description"] = json!(
        "Only with one explicit check. Automatically verify a repair for its counterexample. Never publish."
    );
    let mut check = plan.clone();
    check["properties"]["operation"] = json!({"const":"check"});
    check["required"] = json!(["operation"]);
    json!({"type":"object",
        "description":"Local feedback only. Suggestions never alter tests. Watch is session-owned and read-only. Repair previews by default. Only an explicit publish can edit a scene.",
        "oneOf":[
            {"type":"object","additionalProperties":false,"required":["operation"],"properties":{
                "operation":{"const":"suggest"},"scene":{"type":"string"},
                "scenarios":{"type":"array","maxItems":16,"items":history},
                "paths":{"type":"array","maxItems":32,"items":{"type":"string","maxLength":512}},
                "limit":{"type":"integer","minimum":1,"maximum":32,"default":24}
            }},
            check,
            {"type":"object","additionalProperties":false,"required":["operation","png_sha256"],"properties":{
                "operation":{"const":"frame"},"png_sha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}
            }},
            {"type":"object","additionalProperties":false,"required":["operation"],"properties":{
                "operation":{"const":"watch"},"interval_ms":{"type":"integer","minimum":100,"maximum":60000,"default":1000},
                "plan":plan
            }},
            {"type":"object","additionalProperties":false,"required":["operation"],"properties":{"operation":{"const":"status"}}},
            {"type":"object","additionalProperties":false,"required":["operation"],"properties":{"operation":{"const":"stop"}}},
            {"type":"object","additionalProperties":false,"required":["operation","check","target"],"properties":{
                "operation":{"const":"repair"},"check":search,
                "target":target,
                "visual":super::visual::schema(),
                "proposals":{"type":"array","maxItems":16,"items":{"type":["number","string","boolean"]},
                    "description":"Optional replacement values tried before automatic proposals. Each must fit in 64 KiB."},
                "max_attempts":{"type":"integer","minimum":1,"maximum":16,"default":8},
                "publish":{"type":"object","additionalProperties":false,"required":["preview_id","request_id"],"properties":{
                    "preview_id":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "request_id":{"type":"string","minLength":1,"maxLength":256},
                    "visual_review":{"type":"object","additionalProperties":false,
                        "required":["evidence_id","reviewer","notes","approved"],"properties":{
                            "evidence_id":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                            "reviewer":{"type":"string","minLength":1,"maxLength":128},
                            "notes":{"type":"string","minLength":1,"maxLength":1024},
                            "approved":{"const":true}
                        }}
                }}
            }}
        ]
    })
}
