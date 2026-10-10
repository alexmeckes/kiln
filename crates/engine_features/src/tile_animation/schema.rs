//! One schema provider for component discovery and public tile authoring.
use super::{MAX_TILE_ANIMATION_STEPS, MAX_TILE_ANIMATION_TICKS, MAX_TILE_ANIMATIONS};
use serde_json::{Value, json};

pub fn tile_frame_animations_schema() -> Value {
    let frame = json!({"type":"integer", "minimum":0, "maximum":u16::MAX});
    let step = json!({
        "type":"object", "additionalProperties":false,
        "required":["frame","duration_ticks"],
        "properties":{
            "frame":frame,
            "duration_ticks":{"type":"integer", "minimum":1, "maximum":MAX_TILE_ANIMATION_TICKS}
        }
    });
    json!({
        "type":"array", "maxItems":MAX_TILE_ANIMATIONS,
        "description":"Unique numeric base_frame records. Each clip begins with its base frame and stays inside this atlas; at most 1024 total steps and 216000 ticks per clip. Terrain is resolved before one animation substitution. Dormant clips are validated too.",
        "items":{
            "type":"object", "additionalProperties":false,
            "required":["base_frame","clip"],
            "properties":{
                "base_frame":frame,
                "clip":{
                    "type":"object", "additionalProperties":false,
                    "required":["frames"],
                    "properties":{
                        "looped":{"type":"boolean", "default":false},
                        "frames":{"type":"array", "minItems":1, "maxItems":MAX_TILE_ANIMATION_STEPS, "items":step}
                    }
                }
            }
        }
    })
}
