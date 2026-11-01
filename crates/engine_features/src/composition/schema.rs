//! Legacy built-in component descriptors used by the default type bundle.
use crate::*;
use serde_json::{Value, json};

pub(super) fn descriptor(name: &str) -> Value {
    match name {
        ANIMATION => {
            json!({
                "description": "Deterministic fixed-tick self-animation; linear properties, shortest-arc normalized quaternion lerp. Loop phase wraps at duration; nonloops sample the endpoint.",
                "fields": {
                    "duration_ticks": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 216000
                    },
                    "looped": {
                        "type": "boolean",
                        "default": false
                    },
                    "autoplay": {
                        "type": "boolean",
                        "default": true
                    },
                    "tracks": {
                        "type": "array",
                        "max_length": 16,
                        "items": {
                            "property": {
                                "enum": ["translation", "rotation", "scale", "color", "roughness", "metallic"]
                            },
                            "keys": {
                                "type": "array",
                                "items": {
                                    "tick": "integer, strictly increasing from0",
                                    "value": "finite numbers;4 rotation,3 vector/color,1 scalar"
                                }
                            }
                        }
                    },
                    "markers": {
                        "type": "array",
                        "max_length": 128,
                        "default": [],
                        "items": {
                            "tick": "integer within duration",
                            "name": "bounded nonempty string"
                        }
                    }
                }
            })
        }
        ANIMATION_STATE => {
            json!({
                "scope": "runtime",
                "initialization": "Absent state is initialized from autoplay on the next animation update or control command; existing state is preserved.",
                "requires": [ANIMATION],
                "fields": {
                    "playing": {
                        "type": "boolean"
                    },
                    "position_ticks": {
                        "type": "integer",
                        "maximum": 216000
                    },
                    "cycles": {
                        "type": "integer",
                        "maximum": engine_core::MAX_TICK
                    }
                }
            })
        }
        UI => {
            json!({
                "description": "Viewport-pixel layout. Optional scalar resource binding; format substitutes {value} without evaluating code.",
                "fields": {
                    "kind": {
                        "enum": ["text", "panel", "button"],
                        "default": "text"
                    },
                    "text": {
                        "type": "string",
                        "max_length": 4096,
                        "default": ""
                    },
                    "rect": {
                        "type": "number_array",
                        "length": 4,
                        "order": "x,y,width,height",
                        "default": [0, 0, 160, 32]
                    },
                    "anchor": {
                        "enum": ["top_left", "top_right", "bottom_left", "bottom_right", "center", "top_center", "bottom_center", "center_left", "center_right"],
                        "default": "top_left"
                    },
                    "color": {
                        "type": "number_array",
                        "length": 4,
                        "default": [1, 1, 1, 1]
                    },
                    "background": {
                        "type": "number_array",
                        "length": 4,
                        "default": [0, 0, 0, 0]
                    },
                    "font_size": {
                        "type": "number",
                        "minimum": 6,
                        "maximum": 256,
                        "default": 16
                    },
                    "visible": {
                        "type": "boolean",
                        "default": true
                    },
                    "fit_viewport": {
                        "type": "boolean",
                        "default": false,
                        "description": "Shrink to viewport preserving symmetric positive edge margins, then anchor and clamp."
                    },
                    "z_index": {
                        "type": "integer",
                        "minimum": -10000,
                        "maximum": 10000,
                        "default": 0
                    },
                    "action": {
                        "type": "string_or_null",
                        "default": null
                    },
                    "binding": {
                        "type": "object_or_null",
                        "default": null,
                        "fields": {
                            "resource": "registered resource name",
                            "pointer": "JSON pointer to scalar",
                            "format": "string containing {value} or numeric {value:.0} through {value:.6}"
                        }
                    }
                }
            })
        }
        UI_STATE => {
            json!({
                "scope": "runtime",
                "initialization": "Absent state is resolved on the next UI update.",
                "requires": [UI],
                "fields": {
                    "text": {
                        "type": "string",
                        "max_length": 8192
                    },
                    "visible": {
                        "type": "boolean"
                    }
                }
            })
        }
        AUDIO_SOURCE => {
            json!({
                "description": "Asset-backed host audio. Logical transport is deterministic; duration is optional authoring metadata. Decoding/device latency do not drive simulation.",
                "fields": {
                    "asset": {
                        "type": "string",
                        "format": "sha256"
                    },
                    "gain": {
                        "type": "number",
                        "minimum": 0,
                        "maximum": 4,
                        "default": 1
                    },
                    "looped": {
                        "type": "boolean",
                        "default": false
                    },
                    "spatial": {
                        "type": "boolean",
                        "default": false
                    },
                    "autoplay": {
                        "type": "boolean",
                        "default": false
                    },
                    "duration_ticks": {
                        "type": "integer_or_null",
                        "minimum": 1,
                        "maximum": 216000,
                        "default": null
                    }
                }
            })
        }
        AUDIO_STATE => {
            json!({
                "scope": "runtime",
                "initialization": "Absent state is initialized from autoplay on the next audio update or control command; existing state is preserved.",
                "requires": [AUDIO_SOURCE],
                "fields": {
                    "playing": {
                        "type": "boolean"
                    },
                    "position_ticks": {
                        "type": "integer",
                        "maximum": engine_core::MAX_TICK
                    },
                    "generation": {
                        "type": "integer",
                        "maximum": u32::MAX
                    }
                }
            })
        }
        INPUT_MAP => {
            json!({
                "description": "Maps device samples to registered logical actions; merge contributions then clamp[-1,1]. Gamepad axes use rescaled deadzones.",
                "fields": {
                    "pointer_lock": {"type":"boolean", "default":false, "description":"Optional browser/native-desktop relative capture after a primary gesture; unsupported hosts keep ordinary input. Mobile does not capture; WebView support varies. Escape, focus loss, pause, save/load and reset release it."},
                    "bindings": {
                        "type": "array",
                        "max_length": 256,
                        "items": {
                            "tag": "kind",
                            "variants": {
                                "keyboard": {
                                    "code": "KeyboardEvent.code",
                                    "action": "registered action",
                                    "value": "[-1,1]"
                                },
                                "mouse_button": {
                                    "button": "0..7",
                                    "action": "registered action",
                                    "value": "[-1,1]"
                                },
                                "mouse_axis": {
                                    "axis": "x|y|wheel",
                                    "action": "registered action",
                                    "sensitivity": "nonzero[-10,10]"
                                },
                                "pointer_axis": {
                                    "axis": "x|y",
                                    "action": "registered action",
                                    "min": "finite world minimum [-10000,10000]",
                                    "max": "finite world maximum greater than minimum; normalized to [-1,1]"
                                },
                                "pointer_plane_axis": {
                                    "axis": "x|y|z",
                                    "normal": "unit world float3; XZ ground uses [0,1,0]",
                                    "offset": "normal.dot(point), finite [-100000,100000]",
                                    "action": "registered action",
                                    "min": "finite world minimum [-10000,10000]",
                                    "max": "finite world maximum greater than minimum; normalized to [-1,1]"
                                },
                                "gamepad_player_button": {
                                    "player": "explicit claimed player 0..7",
                                    "button": "0..31",
                                    "action": "registered action"
                                },
                                "gamepad_player_axis": {
                                    "player": "explicit claimed player 0..7",
                                    "axis": "0..15", "action": "registered action",
                                    "deadzone": "[0,0.95]", "scale": "[-1,1]"
                                },
                                "gamepad_button": {
                                    "gamepad": "0..7",
                                    "button": "0..31",
                                    "action": "registered action"
                                },
                                "gamepad_axis": {
                                    "gamepad": "0..7",
                                    "axis": "0..15",
                                    "action": "registered action",
                                    "deadzone": "[0,0.95]",
                                    "scale": "[-1,1]"
                                }
                            }
                        }
                    }
                }
            })
        }
        _ => Value::Null,
    }
}
#[cfg(test)]
mod controller_schema_tests {
    #[test]
    fn descriptor_exposes_explicit_player_bindings() {
        let text = super::descriptor("engine.input_map@1").to_string();
        assert!(text.contains("gamepad_player_button"));
        assert!(text.contains("gamepad_player_axis"));
        assert!(text.contains("explicit claimed player 0..7"));
    }
}
