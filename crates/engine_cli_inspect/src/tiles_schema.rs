//! Discovery contracts for named tile editing and resolved terrain evidence.
//! These describe wire data; Project::tiles remains the admission authority.
use engine_features::TerrainMode;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn request_schema() -> Value {
    let scene = json!({
        "type": "string",
        "description": "Existing project-relative scene. All preparations pin original document_revision and validation_catalog; apply/transact writes returned operations."
    });
    let map = json!({
        "type": "string",
        "format": "uuid",
        "description": "Existing entity UUID; candidate may initialize a new map on that entity"
    });
    json!({
        "description": "Read-only named tile preparation and isolated animation sampling. Terrain resolution selects base frames before fixed-tick animation. Persist complete returned source/projection operations with the original guards; sampled preview frames are presentation only.",
        "x-response": response_schema(),
        "oneOf": [
            {"type":"object","additionalProperties":false,"required":["action","scene","map"],"properties":{"action":{"const":"chunk_inspect"},"scene":scene,"map":map,"center":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"integer","minimum":-32768,"maximum":32767}}}},
            {"type":"object","additionalProperties":false,"required":["action","scene","map","document_revision","validation_catalog","candidate"],"properties":{"action":{"const":"chunk_prepare"},"scene":scene,"map":map,"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},"candidate":{"type":"object","description":"Complete engine.chunked_level_map@1 source; discover its registered contract. Shared Tileset and at most128 canonical column,row keys; no generated runtime components."}}},
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "scene"],
                "properties": {"action": {"const": "inspect"}, "scene": scene, "map": map}
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "scene", "map", "document_revision", "validation_catalog"],
                "properties": {
                    "action": {"const": "prepare"},
                    "scene": scene,
                    "map": map,
                    "document_revision": {"type": "string"},
                    "validation_catalog": {"type": "string"},
                    "candidate": candidate_schema(),
                    "edits": edits_schema()
                }
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "scene", "map", "ticks", "document_revision", "validation_catalog"],
                "properties": {
                    "action": {"const": "preview"},
                    "scene": scene,
                    "map": map,
                    "ticks": {"type": "integer", "minimum": 0, "maximum": 600,
                        "description": "Private sample clock, independent of authored autoplay; never steps live gameplay"},
                    "document_revision": {"type": "string"},
                    "validation_catalog": {"type": "string"},
                    "candidate": {"$ref": "#/oneOf/3/properties/candidate"}
                }
            }
        ]
    })
}

fn cell_schema() -> Value {
    json!({
        "type": "array", "minItems": 2, "maxItems": 2,
        "items": {"type": "integer", "minimum": 0, "maximum": 127}
    })
}

fn edits_schema() -> Value {
    let cell = cell_schema();
    let size = json!({
        "type": "array", "minItems": 2, "maxItems": 2,
        "items": {"type": "integer", "minimum": 1, "maximum": 128}
    });
    let tile = json!({
        "type": ["string", "null"],
        "description": "Named tileset definition; null erases"
    });
    json!({
        "type": "array", "maxItems": 256,
        "items": {"oneOf": [
            {
                "type": "object", "additionalProperties": false,
                "required": ["op", "cell", "tile"],
                "properties": {"op": {"const": "paint"}, "cell": cell, "tile": tile}
            },
            {
                "type": "object", "additionalProperties": false,
                "required": ["op", "origin", "size", "tile"],
                "properties": {"op": {"const": "rectangle"}, "origin": cell, "size": size, "tile": tile}
            },
            {
                "type": "object", "additionalProperties": false,
                "required": ["op", "cell", "tile"],
                "properties": {"op": {"const": "fill"}, "cell": cell, "tile": tile}
            },
            {
                "type": "object", "additionalProperties": false,
                "required": ["op", "origin", "stamp"],
                "properties": {
                    "op": {"const": "stamp"},
                    "origin": cell,
                    "stamp": {"type": "string"},
                    "transparent": {
                        "type": "boolean", "default": true,
                        "description": "Null stamp cells leave destination unchanged; false erases them"
                    }
                }
            }
        ]}
    })
}

fn candidate_schema() -> Value {
    json!({
        "type": "object",
        "description": "Optional complete engine.level_map@1 replacement using its registered schema; source for subsequent edits. Tile definitions may add terrain or collision overrides while retaining their required manual frame, solid flag and tags.",
        "properties": {
            "animation_autoplay": {"type":"boolean", "default":true},
            "tileset": {
                "type": "object",
                "properties": {
                    "frame_animations": engine_features::tile_frame_animations_schema(),
                    "tiles": {
                        "type": "object",
                        "additionalProperties": {
                            "type": "object",
                            "properties": {
                                "terrain": {"oneOf": [{"type": "null"}, terrain_schema()]},
                                "collision": {"oneOf": [{"type":"null"}, collision_schema()]}
                            }
                        }
                    }
                }
            }
        }
    })
}

fn collision_schema() -> Value {
    json!({
        "description":"Requires solid:true. Absent/null preserves the full cell. Polygon coordinates are normalized from the cell top-left; authored order must be strictly convex counterclockwise. One-way top affects only character movement; adjacent cells merge into horizontal support/drop runs. One-way maps must be world-upright.",
        "oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind","vertices"],"properties":{
                "kind":{"const":"polygon"},
                "vertices":{"type":"array","minItems":3,"maxItems":8,"items":{
                    "type":"array","minItems":2,"maxItems":2,"prefixItems":[
                        {"type":"number","minimum":0,"maximum":1},
                        {"type":"number","minimum":-1,"maximum":0}
                    ],"items":false
                }}
            }},
            {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"one_way_top"}}}
        ]
    })
}

fn terrain_schema() -> Value {
    json!({
        "description": "Bits N=1,E=2,S=4,W=8; blob adds NE=16,SE=32,SW=64,NW=128 only when both adjacent cardinal neighbors connect. Empty/outside cells do not connect. Terrain rules select the frame instead of the definition's manual frame.",
        "oneOf": [terrain_mode_schema(TerrainMode::Cardinal), terrain_mode_schema(TerrainMode::Blob)]
    })
}

fn terrain_mode_schema(mode: TerrainMode) -> Value {
    let keys: Vec<_> = engine_features::legal_terrain_masks(mode)
        .iter()
        .map(u8::to_string)
        .collect();
    let frames: BTreeMap<_, _> = keys
        .iter()
        .map(|key| {
            (
                key,
                json!({"type": "integer", "minimum": 0, "maximum": 65535}),
            )
        })
        .collect();
    json!({
        "type": "object", "additionalProperties": false,
        "required": ["group", "mode", "frames"],
        "properties": {
            "group": {
                "type": "string", "minLength": 1, "maxLength": 64,
                "pattern": "^[A-Za-z0-9_.-]+$",
                "description": "Adjacent terrain definitions with the same group connect, including different tile names or modes"
            },
            "mode": {"const": mode},
            "frames": {
                "type": "object", "additionalProperties": false,
                "required": keys,
                "properties": frames,
                "description": "Complete exact decimal-mask lookup (16 cardinal or 47 gated blob masks), each frame inside the selected atlas; duplicate or aliased keys are rejected"
            }
        }
    })
}

fn resolved_cell_schema() -> Value {
    json!({
        "type": "object",
        "description": "One in-bounds cell, including empty cells; terrain explains the exact shared resolver result",
        "required": ["cell", "tile", "frame", "solid"],
        "properties": {
            "cell": cell_schema(),
            "tile": {"type": ["string", "null"]},
            "frame": {"type": ["integer", "null"], "minimum": 0, "maximum": 65535},
            "solid": {"type": "boolean"},
            "collision": collision_schema(),
            "terrain": {
                "type": "object", "required": ["group", "mode", "mask"],
                "properties": {
                    "group": {"type": "string"},
                    "mode": {"enum": ["cardinal", "blob"]},
                    "mask": {"type": "integer", "minimum": 0, "maximum": 255}
                }
            }
        }
    })
}

fn cell_changes_schema() -> Value {
    let endpoint = json!({
        "oneOf": [{"type": "null"}, resolved_cell_schema()],
        "description": "Null only for coordinates outside that map's bounds; an empty in-bounds cell still has a resolved row"
    });
    json!({
        "type": "object",
        "properties": {
            "compared_cells": {"type": "integer", "maximum": 8192},
            "changed_cells": {"type": "integer", "maximum": 8192},
            "source_cells": {"type": "integer", "maximum": 8192},
            "visual_cells": {"type": "integer", "maximum": 8192},
            "solid_cells": {"type": "integer", "maximum": 8192},
            "resolution_cells": {"type": "integer", "maximum": 8192},
            "cells": {
                "type": "array", "maxItems": 8192,
                "description": "Only changed coordinates, row-major, including neighbors recomputed by the shared terrain resolver",
                "items": {
                    "type": "object",
                    "properties": {
                        "cell": cell_schema(),
                        "before": endpoint,
                        "after": endpoint,
                        "source_changed": {
                            "type": "boolean",
                            "description": "Selected tile, definition, selected animation/autoplay or map bounds changed"
                        },
                        "visual_changed": {
                            "type": "boolean",
                            "description": "Resolved frame, selected animation/autoplay or occupied-cell texture, atlas, geometry, tint, layer or filter changed"
                        },
                        "solid_changed": {
                            "type": "boolean",
                            "description": "Solid occupancy, polygon/one-way override or solid-cell geometry changed"
                        },
                        "resolution_changed": {
                            "type": "boolean",
                            "description": "Terrain group, mode or neighbor mask changed, even if the selected frame stayed the same"
                        }
                    }
                }
            }
        }
    })
}

fn response_schema() -> Value {
    let resolved_cells = json!({
        "type": "array", "maxItems": 4096,
        "items": resolved_cell_schema(),
        "description": "Complete row-major list, ordered by Y then X; source bounds guarantee completeness without truncation"
    });
    json!({
        "description": "Additional fields in ordinary guarded tile responses. Inspection admits at most 16 maps and 16384 total cells; preparation compares at most 8192 coordinates from two bounded maps.",
        "inspect": {"maps": {"resolved_cells": resolved_cells,
            "animation_cells":"Present for animated maps; complete row-major samples at tick zero include base_frame, frame and optional animation step/cycles/finished evidence"}},
        "prepare": {"resolved_cells": resolved_cells, "changes": cell_changes_schema()},
        "preview": {"resolved_cells":resolved_cells, "changes":cell_changes_schema(),
            "preview":"Detached static sampled scene, state, cells and presentation. Physics, source ownership and game components are stripped; persist candidate_components/operations instead. Original guards remain authoritative."}
    })
}
