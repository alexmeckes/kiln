use super::*;
use serde_json::{Value, json};

fn pair(minimum: f64, maximum: f64) -> Value {
    json!({"type":"array", "minItems":2, "maxItems":2,
        "items":{"type":"number", "minimum":minimum, "maximum":maximum}})
}

pub fn navigation_grid2d_schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false,
        "required":["origin","cell_size"],
        "description":"Explicit static world XY frame for the same entity's GridMap. Minimum origin; columns grow +X and rows +Y. Owner transforms do not move it. At most 16 grids/16384 total cells; complete frame within +/-100000 metres; rounded f32 centers must remain inside their cells.",
        "properties":{
            "origin":pair(-100000.,100000.),
            "cell_size":pair(0.01,1000.)
        }
    })
}

pub fn navigation_profile2d_schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false,
        "required":["radius","skin_width"],
        "description":"Conservative square half-extent radius+skin_width; touching blocked cells or outer bounds is blocked. Exact-fit circle corridors may reject. Physics remains movement authority.",
        "properties":{
            "radius":{"type":"number", "minimum":0.001, "maximum":1000},
            "skin_width":{"type":"number", "minimum":0, "maximum":0.2}
        }
    })
}

pub fn navigation_excluded_cells_schema() -> Value {
    json!({
        "type":"array", "maxItems":MAX_NAVIGATION_CELLS2D, "uniqueItems":true,
        "default":[], "description":"Explicit existing grid cells, treated as blocked; no collider or occupant inference.",
        "items":{"type":"array", "minItems":2, "maxItems":2,
            "items":{"type":"integer", "minimum":0, "maximum":255}}
    })
}

pub fn navigation_query2d_schema() -> Value {
    json!({
        "type":"object", "additionalProperties":false,
        "required":["start","goal","profile","max_cost"],
        "description":"Exact endpoint links through a deterministic weighted four-neighbor center graph, with no snapping. Cost sums entered cells, excluding start/endpoint links. At most 512 path cells/514 waypoints. Identical clear endpoints produce one waypoint.",
        "properties":{
            "start":pair(-100000.,100000.), "goal":pair(-100000.,100000.),
            "profile":navigation_profile2d_schema(),
            "excluded_cells":navigation_excluded_cells_schema(),
            "max_cost":{"type":"integer", "minimum":0, "maximum":MAX_NAVIGATION_COST2D}
        }
    })
}
