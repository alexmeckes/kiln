use serde_json::{Value, json};

fn with_default(mut schema: Value, value: impl serde::Serialize) -> Value {
    schema["default"] = json!(value);
    schema
}
fn number(minimum: f32, maximum: f32) -> Value {
    json!({"type":"number","minimum":minimum,"maximum":maximum})
}
fn integer(minimum: u32, maximum: u32) -> Value {
    json!({"type":"integer","minimum":minimum,"maximum":maximum})
}
fn vector(length: u32, minimum: f32, maximum: f32) -> Value {
    json!({"type":"array","minItems":length,"maxItems":length,"items":number(minimum,maximum)})
}
fn curve(value: Value) -> Value {
    json!({"type":"array","minItems":2,"maxItems":16,"description":"Strictly increasing times with endpoints 0 and 1", "items":{
        "type":"object","additionalProperties":false,"required":["time","value"],
        "properties":{"time":number(0.,1.),"value":value}
    }})
}
/// Shared by descriptors and all public authoring transports; cross-field bounds
/// (interval/lifetime, distance thresholds and key ordering) also validate in Rust.
pub fn trail_emitter_schema() -> Value {
    let defaults = super::TrailEmitter::default();
    json!({"type":"object","additionalProperties":false,"properties":{
        "capacity":with_default(integer(2,128),defaults.capacity),"autoplay":{"type":"boolean","default":defaults.autoplay},
        "space":{"enum":["world","local"],"default":defaults.space},
        "dimension":{"enum":["xy","billboard"],"default":defaults.dimension},
        "sample_target":{"anyOf":[{"type":"null"},{"type":"string","format":"uuid"}],"default":defaults.sample_target},
        "sample_offset":with_default(vector(3,-1000.,1000.),defaults.sample_offset),"sample_interval_ticks":with_default(integer(1,60),defaults.sample_interval_ticks),
        "min_distance":with_default(number(0.,1000.),defaults.min_distance),"break_distance":{"type":"number","exclusiveMinimum":0,"maximum":100000,"default":defaults.break_distance},
        "lifetime_ticks":with_default(integer(2,3600),defaults.lifetime_ticks),"width":with_default(curve(number(0.,100.)),defaults.width),"color":with_default(curve(vector(4,0.,1.)),defaults.color),
        "texture":{"anyOf":[{"type":"null"},{"type":"string","pattern":"^[0-9a-f]{64}$"}],"default":defaults.texture},
        "soft_distance":{"type":"number","minimum":0,"maximum":100,"default":0,"description":"Billboard-only opaque intersection fade in view-space metres; zero preserves ordinary depth testing."},
        "blend":{"enum":["alpha","additive"],"default":defaults.blend},
        "layer":{"type":"integer","minimum":-10000,"maximum":10000,"default":defaults.layer}
    }})
}
pub fn trail_preview_request_schema() -> Value {
    let defaults = super::TrailPreviewRequest::default();
    json!({"type":"object","additionalProperties":false,"properties":{
        "ticks":with_default(integer(0,600),defaults.ticks),
        "break_ticks":{"type":"array","maxItems":64,"items":integer(1,600),"default":defaults.break_ticks,"description":"Strictly increasing completed tick numbers"},
        "motion":{"default":defaults.motion,"anyOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["keys"],"properties":{
            "keys":{"type":"array","minItems":1,"maxItems":64,"description":"Strictly increasing tick numbers starting at 0", "items":{
                "type":"object","additionalProperties":false,"required":["tick","local_translation"],
                "properties":{"tick":integer(0,600),"local_translation":vector(3,-100000.,100000.)}
            }}
        }}]}
    }})
}
