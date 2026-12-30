use serde_json::{Value, json};

pub(crate) fn schema() -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let percent = json!({"type":"number","minimum":0,"maximum":100,"default":0});
    let size = json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"integer","minimum":1,"maximum":2048}});
    let name = json!({"type":"string","pattern":"^[A-Za-z0-9_-]{1,64}$"});
    let rule = |kind: &str, extra: Value, required: &[&str]| {
        let mut props = json!({"entity":id,"kind":{"const":kind}});
        props
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut keys = vec!["kind", "entity"];
        keys.extend_from_slice(required);
        json!({"type":"object","additionalProperties":false,"properties":props,"required":keys})
    };
    let rules = json!({"type":"array","maxItems":16,"items":{"oneOf":[
        rule("visible",json!({"min_pixels":{"type":"integer","minimum":1,"maximum":4194304,"default":1},
            "fully_in_frame":{"type":"boolean","default":false}}),&[]),
        rule("readable",json!({"min_font_px":{"type":"number","minimum":1,"maximum":2048,"default":12},
            "min_contrast":{"type":"number","minimum":1,"maximum":21,"default":4.5},
            "contains":{"type":"string","minLength":1,"maxLength":256}}),&[]),
        rule("unobstructed",json!({"max_occlusion_percent":percent}),&[]),
        rule("no_overlap",json!({"other":id,"max_overlap_percent":percent}),&["other"]),
        rule("inside",json!({"rect":{"type":"array","minItems":4,"maxItems":4,
            "items":{"type":"number","minimum":0,"maximum":1}}}),&["rect"]),
    ]}});
    let scenario = crate::scenario::request_schema();
    let point = json!({"type":"object","additionalProperties":false,"required":["name"],
        "oneOf":[{"required":["at"]},{"required":["when"]}],
        "properties":{"name":name,"at":{"type":"integer","minimum":0,"maximum":3600},
            "when":scenario["properties"]["assertions"]["items"],"rules":rules}});
    let case = json!({"type":"object","additionalProperties":false,"required":["name","scenario","checkpoints"],
        "properties":{"name":name,"viewport":size,"rules":rules,
            "scenario":{"oneOf":[{"type":"string","description":"Path of a declared test"},scenario]},
            "checkpoints":{"type":"array","minItems":1,"maxItems":8,"items":point},
            "baseline":{"type":"object","additionalProperties":false,"required":["id"],"properties":{
                "id":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "channel_tolerance":{"type":"integer","minimum":0,"maximum":255,"default":0},
                "max_diff_percent":percent}}}});
    json!({"type":"object","additionalProperties":false,
        "description":"Rendered checkpoints, optional image baselines and mandatory visual review. Omit when checks/visual.json is present.",
        "properties":{"viewport":size,"software":{"type":"boolean","default":false},
            "cases":{"type":"array","maxItems":8,"items":case}}})
}
