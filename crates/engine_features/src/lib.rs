//! Reusable deterministic animation, UI, audio transport, input mapping and prefabs.
//! Browser device APIs remain in the host; checkpointed intent lives in the kernel.
pub mod animation;
pub mod animation_blend;
pub mod animation_controller;
pub mod animation_machine;
pub mod audio;
pub mod audio_mixer;
pub mod behavior;
pub mod behavior_animation;
pub mod camera;
pub mod camera_composition;
pub mod camera_composition_obstruction;
pub mod chunked_tiles;
pub use chunked_tiles::*;
mod dormancy;
pub mod foot_plant;
pub mod full_body_ik;
pub mod gpu_particles;
pub mod grid;
pub mod ik;
pub use full_body_ik::*;
pub mod input;
pub mod interaction;
pub mod morph_animation;
pub mod navigation;
pub mod navigation2d;
mod navigation_links;
mod navigation_mesh_prepare;
pub mod pose_constraints;
pub use navigation_links::{
    MAX_NAVIGATION_LINKS, NavigationLink, NavigationLinkKind, NavigationTraversalCapabilities,
    navigation_link_flight,
};
pub use navigation_mesh_prepare::{
    NavigationMeshBlocker, NavigationTriangleRecipe, PreparedTriangleNavigation,
    prepare_triangle_navigation,
};
pub mod motion_warp;
pub mod navigation_prepare;
pub mod particles;
pub mod paths;
pub mod perception;
pub use perception::*;
pub mod prefab;
pub mod rig;
pub mod root_motion;
pub use motion_warp::*;
pub mod background;
pub mod runtime_tweens;
mod runtime_validation;
pub mod scene_layers;
pub mod sequence;
pub mod sequence_preview;
pub mod sequence_targets;
pub mod sprite_animation;
pub mod terrain;
pub mod tile_animation;
pub mod tiles;
pub mod trails;
pub mod transform_constraints;
pub mod ui;
pub mod ui_bitmap_font;
pub mod ui_control;
pub mod ui_drag;
pub mod ui_focus;
pub mod ui_grid;
pub mod ui_layout;
pub mod ui_locale;
pub mod ui_mask;
pub mod ui_motion;
mod ui_numeric;
pub mod ui_popup;
pub mod ui_progress;
pub mod ui_shaping;
mod ui_source;
pub mod ui_text;
pub mod ui_viewport;
pub mod ui_visual;
pub mod ui_world_anchor;
pub use ui_shaping::*;
pub mod ui_collection;
mod ui_collection_events;
pub use ui_collection_events::*;
mod ui_collection_presentation;
pub use ui_collection_presentation::*;
pub mod ui_widgets;
pub mod visual_preview;
pub mod world;
pub mod world_archive;
pub mod world_layer_archive;
pub use animation::*;
pub use animation_blend::*;
pub use animation_controller::*;
pub use animation_machine::*;
pub use audio::*;
pub use audio_mixer::*;
pub use behavior::*;
pub use behavior_animation::*;
pub use camera::*;
pub use camera_composition::*;
pub use camera_composition_obstruction::*;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, Scene};
pub use foot_plant::*;
pub use grid::*;
pub use ik::*;
pub use input::*;
pub use interaction::*;
pub use morph_animation::*;
pub use navigation::*;
pub use navigation_prepare::*;
pub use navigation2d::*;
pub use particles::*;
pub use paths::*;
pub use pose_constraints::*;
pub use prefab::*;
pub use rig::*;
pub use root_motion::*;
pub use runtime_tweens::*;
pub use scene_layers::*;
pub use sequence::*;
use serde_json::{Value, json};
pub use sprite_animation::*;
pub use tile_animation::*;
pub use tiles::*;
pub use trails::*;
pub use transform_constraints::*;
pub use ui::*;
pub use ui_bitmap_font::*;
pub use ui_collection::*;
pub use ui_control::*;
pub use ui_drag::*;
pub use ui_focus::*;
pub use ui_grid::*;
pub use ui_layout::*;
pub use ui_locale::*;
pub use ui_mask::*;
pub use ui_motion::*;
pub use ui_popup::*;
pub use ui_progress::*;
pub use ui_text::*;
pub use ui_viewport::*;
pub use ui_visual::*;
pub use ui_widgets::*;
pub use ui_world_anchor::*;
pub use world::*;
pub use world_archive::{WORLD_ARCHIVE, WorldArchive};
pub use world_layer_archive::{WORLD_LAYER_ARCHIVE, WorldLayerArchive};
pub const ANIMATION: &str = "engine.animation@1";
pub const ANIMATION_STATE: &str = "engine.animation_state@1";
pub const UI: &str = "engine.ui@1";
pub const UI_STATE: &str = "engine.ui_state@1";
pub const AUDIO_SOURCE: &str = "engine.audio_source@1";
pub const AUDIO_STATE: &str = "engine.audio_state@1";
pub const INPUT_MAP: &str = "engine.input_map@1";
pub(crate) fn asset_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn descriptor(name: &str) -> Value {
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
pub struct FeaturesTypesPlugin;
impl Plugin for FeaturesTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let scene_validators = builder
            .model_registry()
            .capture_scene_validator_registrations();
        rig::register(builder)?;
        morph_animation::register(builder)?;
        ik::register(builder)?;
        full_body_ik::register(builder)?;
        foot_plant::register(builder)?;
        pose_constraints::register(builder)?;
        animation_machine::register(builder)?;
        animation_blend::register(builder)?;
        animation_controller::register(builder)?;
        root_motion::register(builder)?;
        motion_warp::register(builder)?;
        camera::register(builder)?;
        navigation::register(builder)?;
        particles::register(builder)?;
        gpu_particles::register(builder)?;
        trails::register(builder)?;
        sprite_animation::register(builder)?;
        behavior_animation::register(builder)?;
        tiles::register(builder)?;
        chunked_tiles::register(builder)?;
        terrain::stream::register(builder)?;
        tile_animation::register(builder)?;
        audio_mixer::register(builder)?;
        perception::register(builder)?;
        world::register(builder)?;
        background::register(builder)?;
        world_archive::register(builder)?;
        world_layer_archive::register(builder)?;
        scene_layers::register(builder)?;
        builder.register_component::<AnimationClip>(
            ANIMATION,
            descriptor(ANIMATION),
            validate_animation,
        )?;
        builder.register_component::<AnimationState>(
            ANIMATION_STATE,
            descriptor(ANIMATION_STATE),
            validate_animation_state,
        )?;
        builder.register_component::<UiElement>(UI, descriptor(UI), validate_ui)?;
        builder.register_component::<UiState>(UI_STATE, descriptor(UI_STATE), validate_ui_state)?;
        ui_visual::register(builder)?;
        ui_motion::register(builder)?;
        ui_mask::register(builder)?;
        ui_viewport::register(builder)?;
        ui_grid::register(builder)?;
        ui_bitmap_font::register(builder)?;
        ui_progress::register(builder)?;
        ui_world_anchor::register(builder)?;
        ui_layout::register(builder)?;
        ui_focus::register(builder)?;
        ui_popup::register(builder)?;
        ui_drag::register(builder)?;
        ui_text::register(builder)?;
        ui_shaping::register(builder)?;
        ui_control::register(builder)?;
        ui_widgets::register(builder)?;
        ui_locale::register(builder)?;
        builder.register_component::<AudioSource>(
            AUDIO_SOURCE,
            descriptor(AUDIO_SOURCE),
            validate_audio,
        )?;
        builder.register_component_asset_references(
            AUDIO_SOURCE,
            vec![AssetReferenceDeclaration::new(
                AssetKind::Audio,
                vec![AssetPathSegment::field("asset")],
            )],
        )?;
        builder.register_component::<AudioState>(
            AUDIO_STATE,
            descriptor(AUDIO_STATE),
            validate_audio_state,
        )?;
        builder.register_component::<InputMap>(
            INPUT_MAP,
            descriptor(INPUT_MAP),
            validate_input_map,
        )?;
        builder.register_component::<PrefabLink>(PREFAB_INSTANCE,json!({
            "requires": ["engine.transform3d@1"],
            "description": "Persistent anchored prefab metadata; mapping/overrides use stable local template UUIDs.",
            "fields": {
                "template_id": {
                    "type": "string",
                    "format": "uuid"
                },
                "template_revision": {
                    "type": "string",
                    "format": "sha256"
                },
                "instance_id": {
                    "type": "string",
                    "format": "uuid"
                },
                "source": {
                    "type": "string_or_null"
                },
                "entity_map": {
                    "type": "object"
                },
                "overrides": {
                    "type": "array",
                    "max_length": 1024
                }
            }
        }),validate_prefab_link)?;
        builder.register_component::<PrefabCompositionLink>(
            PREFAB_COMPOSITION,
            json!({
                "requires":[PREFAB_INSTANCE],
                "description":"Pinned prefab source closure and named parameter intent. Local override identities stay in source space; the prefab link owns expanded entities.",
                "fields":{
                    "root":{"type":"object"},
                    "dependencies":{"type":"array","max_length":MAX_PREFAB_SOURCES},
                    "parameters":{"type":"object"},
                    "overrides":{"type":"array","max_length":1024}
                }
            }),
            validate_prefab_composition_link,
        )?;
        builder.register_component::<GridMap>(GRID_MAP, grid_map_schema(), validate_grid)?;
        navigation2d::register(builder)?;
        builder.register_component::<GridOccupant>(
            GRID_OCCUPANT,
            json!({
                "entity_references": ["/map"],
                "fields": {
                    "map": {"type":"string","format":"uuid"},
                    "cell": {"type":"integer_array","length":2},
                    "blocking": {"type":"boolean"}
                }
            }),
            validate_occupant,
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.grid.scene@1", grid::validate_scene)?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.features.dependencies@1", validate_scene)?;
        sequence_targets::register_sequence_targets(builder)?;
        sequence::register(builder)?;
        runtime_tweens::register(builder)?;
        paths::register(builder)?;
        transform_constraints::register(builder)?;
        behavior::register(builder)?;
        dormancy::register(builder)?;
        // Pair only the callbacks installed above with their audited runtime
        // payload contract. Older custom callbacks keep unrestricted scene
        // access, including when they use the same public validator name.
        let reads = runtime_validation::scene_reads();
        let blocked_present = [
            // Capability and target admission can transitively call arbitrary
            // user code with &Scene. Include orphan states as well as owners.
            BEHAVIOR,
            BEHAVIOR_STATE,
            behavior::tree::BEHAVIOR_TREE,
            behavior::tree::BEHAVIOR_TREE_STATE,
            SEQUENCE,
            SEQUENCE_STATE,
            // Generated-content validators compare complete projections. A
            // withheld payload must never change their ownership diagnostics.
            CHUNKED_LEVEL_MAP,
            CHUNK_STREAM_STATE,
            LEVEL_CHUNK,
            terrain::stream::TERRAIN_STREAM,
            terrain::stream::TERRAIN_STREAM_STATE,
            terrain::stream::TERRAIN_CHUNK,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(&scene_validators, &reads, &blocked_present)?;
        Ok(())
    }
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let (mut ui_count, mut audio_count, mut maps) = (0, 0, 0);
    for (id, entity) in &scene.entities {
        let path = format!("/entities/{id}/components");
        if let Some(value) = entity.components.get(ANIMATION)
            && let Ok(clip) = serde_json::from_value::<AnimationClip>(value.clone())
        {
            for track in clip.tracks {
                let valid = match track.property {
                    AnimationProperty::Translation
                    | AnimationProperty::Rotation
                    | AnimationProperty::Scale => {
                        entity.components.contains_key("engine.transform3d@1")
                    }
                    AnimationProperty::Color => {
                        entity.components.contains_key("engine.material@1")
                            || entity.components.contains_key("engine.shape@1")
                    }
                    AnimationProperty::Roughness | AnimationProperty::Metallic => {
                        entity.components.contains_key("engine.material@1")
                    }
                };
                if !valid {
                    errors.push(Diagnostic::new(
                        "animation_dependency",
                        &path,
                        format!(
                            "Animation property {:?} lacks its target component",
                            track.property
                        ),
                    ));
                }
            }
        }
        if let Some(value) = entity.components.get(PREFAB_INSTANCE)
            && value.get("instance_id").and_then(Value::as_str) != Some(id)
        {
            errors.push(Diagnostic::new(
                "prefab_anchor_identity",
                &path,
                "Prefab instance_id must equal its anchor entity ID",
            ));
        }
        if let Some(value) = entity.components.get(PREFAB_COMPOSITION)
            && let Ok(composition) = serde_json::from_value::<PrefabCompositionLink>(value.clone())
            && entity
                .components
                .get(PREFAB_INSTANCE)
                .and_then(|link| link.get("source"))
                .and_then(Value::as_str)
                != Some(composition.root.path.as_str())
        {
            errors.push(Diagnostic::new(
                "prefab_composition_source",
                &path,
                "Composition source must match its prefab instance source",
            ));
        }
        if entity.components.contains_key(UI) {
            ui_count += 1;
        }
        if entity.components.contains_key(INPUT_MAP) {
            maps += 1;
        }
        if let Some(value) = entity.components.get(AUDIO_SOURCE) {
            audio_count += 1;
            if value.get("spatial") == Some(&Value::Bool(true))
                && !entity.components.contains_key("engine.transform3d@1")
            {
                errors.push(Diagnostic::new(
                    "audio_dependency",
                    &path,
                    "Spatial audio requires a transform",
                ));
            }
        }
    }
    if ui_count > 256 || audio_count > 128 || maps > 256 {
        errors.push(Diagnostic::new(
            "feature_capacity",
            "/entities",
            "At most256 UI elements,128 audio sources,256 input maps",
        ));
    }
    errors
}
pub struct FeaturesPlugin;
impl Plugin for FeaturesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.add_plugin(FeaturesTypesPlugin)?;
        runtime_tweens::install(builder)?;
        chunked_tiles::install(builder)?;
        terrain::stream::install(builder)?;
        background::install(builder)?;
        builder.add_startup_system(
            SystemDescriptor::new("features.initialize")
                .writes(ANIMATION_OBSERVATIONS)
                .writes(PATH_FOLLOWER_STATE)
                .writes(TRANSFORM_CONSTRAINT_STATE)
                .writes("engine.path_cache@1")
                .writes(ANIMATION_STATE)
                .writes(PARTICLE_STATE)
                .writes(TRAIL_STATE)
                .writes(SPRITE_ANIMATION_STATE)
                .writes(TILE_ANIMATION_STATE)
                .writes(AUDIO_STATE)
                .writes(AUDIO_MIXER_STATE)
                .writes(RIG_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(ROOT_MOTION_STATE)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOLLOW_CAMERA_STATE),
            initialize,
        )?;
        let physics = builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "physics.step"));
        let mut animation = SystemDescriptor::new("features.animation")
            .reads(ANIMATION)
            .writes(ANIMATION_STATE)
            .writes("engine.transform3d@1")
            .writes("engine.material@1");
        if physics {
            animation = animation.before("physics.step");
        }
        builder.add_system(
            SystemDescriptor::new("features.paths")
                .reads(SPATIAL_PATH)
                .reads(PATH_FOLLOWER)
                .writes(PATH_FOLLOWER_STATE)
                .writes("engine.path_cache@1"),
            paths::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.path_transform")
                .after("features.paths")
                .before("features.animation")
                .before("features.follow_camera")
                .before("features.trails")
                .reads(PATH_FOLLOWER_STATE)
                .reads(PATH_TRANSFORM)
                .writes("engine.transform3d@1"),
            paths::transform::update,
        )?;
        builder.add_system(animation, animation::update)?;
        let mut sequencing = SystemDescriptor::new("features.sequence")
            .before("features.animation")
            .before("features.follow_camera")
            .before("features.audio")
            .before("features.audio_mixer")
            .before("features.particles")
            .before("features.trails")
            .before("features.gpu_particles")
            .before("features.ui")
            .reads(sequence::SEQUENCE)
            .writes(sequence::SEQUENCE_STATE)
            .writes(AUDIO_MIXER_STATE)
            .writes(sequence::SEQUENCE_CUES)
            .writes(PARTICLE_STATE)
            .writes(TRAIL_STATE)
            .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE);
        let target_components = builder
            .extension::<sequence_targets::SequenceTargetRegistry>()
            .ok_or("Missing sequence target registry")?
            .descriptors()
            .into_iter()
            .map(|target| target.component)
            .collect::<std::collections::BTreeSet<_>>();
        for component in target_components {
            sequencing = sequencing.writes(component);
        }
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| {
                systems
                    .iter()
                    .any(|system| system["name"] == "physics2d.step")
            })
        {
            sequencing = sequencing.before("physics2d.step");
        }
        builder.add_system(sequencing, sequence::update)?;
        builder.add_system(
            SystemDescriptor::new("features.morph_animation")
                .reads(MORPH_ANIMATION)
                .writes(MORPH_ANIMATION_STATE)
                .writes(engine_core::MORPH_WEIGHTS),
            morph_animation::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.animation_machine")
                .before("features.rig")
                .reads(ANIMATION_MACHINE)
                .reads(ANIMATION_PARAMETERS)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(ANIMATION_MACHINE_STATE)
                .writes(RIG_STATE)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes("engine.transform3d@1"),
            animation_machine::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.animation_blend")
                .writes(ANIMATION_OBSERVATIONS)
                .after("features.animation")
                .before("features.rig")
                .reads(ANIMATION_BLEND_GRAPH)
                .reads(ANIMATION_CONTROLLER)
                .reads(ANIMATION_PARAMETERS)
                .reads(RIG)
                .reads(JOINT)
                .reads(ROOT_MOTION)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(ROOT_MOTION_STATE)
                .writes("engine.transform3d@1"),
            animation_blend::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.rig")
                .writes(ANIMATION_OBSERVATIONS)
                .after("features.animation")
                .reads(RIG)
                .reads(JOINT)
                .writes(RIG_STATE)
                .reads(TWO_BONE_IK)
                .reads(FULL_BODY_IK)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes("engine.transform3d@1"),
            rig::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.motion_warp")
                .after("features.rig")
                .after("features.animation_blend")
                .reads(MOTION_WARP)
                .reads(ROOT_MOTION_STATE)
                .reads("engine.transform3d@1")
                .writes(MOTION_WARP_STATE),
            motion_warp::update,
        )?;
        let mut camera = SystemDescriptor::new("features.follow_camera")
            .after("features.rig")
            .reads(FOLLOW_CAMERA)
            .reads("engine.transform3d@1")
            .writes(FOLLOW_CAMERA_STATE);
        if physics {
            camera = camera.after("physics.step");
        }
        builder.add_system(camera, camera::update)?;
        let mut constraints = SystemDescriptor::new("features.transform_constraints")
            .after("features.animation")
            .after("features.animation_blend")
            .after("features.rig")
            .after("features.sequence")
            .after("features.tweens")
            .after("features.path_transform")
            .before("features.follow_camera")
            .before("features.trails")
            .before("features.particles")
            .reads(TRANSFORM_CONSTRAINT)
            .writes(TRANSFORM_CONSTRAINT_STATE)
            .writes("engine.transform3d@1");
        for step in ["physics.step", "physics2d.step"] {
            if builder.catalog()["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|s| s["name"] == step))
            {
                constraints = constraints.after(step);
            }
        }
        builder.add_system(constraints, transform_constraints::update)?;
        builder.add_system(
            SystemDescriptor::new("features.audio")
                .reads(AUDIO_SOURCE)
                .writes(AUDIO_STATE),
            audio::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.audio_mixer")
                .reads(AUDIO_MIXER)
                .writes(AUDIO_MIXER_STATE),
            audio_mixer::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui_drag").before("features.ui"),
            ui_drag::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui_widgets")
                .before("features.ui")
                .reads(UI_WIDGET)
                .writes(UI_WIDGET_STATE),
            ui_widgets::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui_locale")
                .before("features.ui")
                .reads(UI_LOCALE)
                .writes(UI_LOCALE_STATE),
            ui_locale::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.ui")
                .reads(UI)
                .writes(UI_STATE),
            ui::update,
        )?;
        let mut particles = SystemDescriptor::new("features.particles")
            .after("features.rig")
            .reads(PARTICLE_EMITTER)
            .reads("engine.transform3d@1")
            .writes(PARTICLE_STATE);
        if physics {
            particles = particles.after("physics.step");
        }
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "physics2d.step"))
        {
            particles = particles.after("physics2d.step");
        }
        builder.add_system(particles, particles::update)?;
        builder.add_system(
            SystemDescriptor::new("features.gpu_particles")
                .after("features.particles")
                .reads(engine_model::gpu_particles::GPU_PARTICLE_EMITTER)
                .reads("engine.transform3d@1")
                .writes(engine_model::gpu_particles::GPU_PARTICLE_STATE),
            gpu_particles::update,
        )?;
        // Trail history observes completed pose and movement. Reciprocal edges
        // in each physics plugin cover the opposite plugin installation order.
        let mut trails = SystemDescriptor::new("features.trails")
            .after("features.rig")
            .after("features.animation_blend")
            .after("features.sequence")
            .reads(TRAIL_EMITTER)
            .reads("engine.transform3d@1")
            .writes(TRAIL_STATE);
        for step in ["physics.step", "physics2d.step"] {
            if builder.catalog()["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|system| system["name"] == step))
            {
                trails = trails.after(step);
            }
        }
        builder.add_system(trails, trails::update)?;
        builder.add_system(
            SystemDescriptor::new("features.sprite_animation")
                .writes(ANIMATION_OBSERVATIONS)
                .reads(SPRITE_ANIMATION)
                .writes(SPRITE_ANIMATION_STATE),
            sprite_animation::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("features.tile_animation")
                .reads(LEVEL_MAP)
                .writes(TILE_ANIMATION_STATE),
            tile_animation::update,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("features.reconcile")
                .writes(PATH_FOLLOWER_STATE)
                .writes(TRANSFORM_CONSTRAINT_STATE)
                .writes("engine.path_cache@1")
                .writes(ANIMATION_OBSERVATIONS)
                .writes(RIG_STATE)
                .writes(ANIMATION_BLEND_STATE)
                .writes(ANIMATION_CONTROLLER_STATE)
                .writes(MORPH_ANIMATION_STATE)
                .writes(TWO_BONE_IK_STATE)
                .writes(FULL_BODY_IK_STATE)
                .writes(FOOT_PLANT_STATE)
                .writes(JOINT_CONSTRAINT_STATE)
                .writes(SPRITE_ANIMATION_STATE)
                .writes(TILE_ANIMATION_STATE)
                .writes(PARTICLE_STATE)
                .writes(TRAIL_STATE)
                .writes(AUDIO_STATE)
                .writes(AUDIO_MIXER_STATE)
                .writes(UI_STATE),
            reconcile,
        )?;
        builder.add_plugin(behavior::BehaviorPlugin)?;
        builder.add_restore_validator(validate_world);
        Ok(())
    }
}
fn initialize(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    reconcile(world, context)
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    paths::validate_world(world)?;
    transform_constraints::validate_world(world)?;
    chunked_tiles::validate_world(world)?;
    terrain::stream::validate_world(world)?;
    sequence::validate_world(world)?;
    runtime_tweens::validate_world(world)?;
    animation::validate_world(world)?;
    morph_animation::validate_world(world)?;
    rig::validate_world(world)?;
    animation_machine::validate_world(world)?;
    animation_blend::validate_world(world)?;
    animation_controller::validate_world(world)?;
    root_motion::validate_world(world)?;
    motion_warp::validate_world(world)?;
    ik::validate_world(world)?;
    camera::validate_world(world)?;
    audio::validate_world(world)?;
    audio_mixer::validate_world(world)?;
    particles::validate_world(world)?;
    gpu_particles::validate_world(world)?;
    trails::validate_world(world)?;
    sprite_animation::validate_world(world)?;
    tile_animation::validate_world(world)?;
    behavior_animation::validate_world(world)?;
    ui_widgets::validate_world(world)?;
    ui_drag::validate_world(world)?;
    ui_popup::validate_world(world)?;
    ui_locale::validate_world(world)?;
    ui::validate_actions(world)?;
    ui_control::validate_actions(world)
}

/// Admission of a closed entity fragment must not advance or resample retained
/// clocks/poses. New entities acquire the same initial state as fresh startup;
/// their one-time sprite entry events are part of successful admission.
fn reconcile(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    paths::initialize(world)?;
    ui_widgets::initialize(world)?;
    ui_drag::initialize(world)?;
    ui_locale::initialize(world)?;
    ui::validate_actions(world)?;
    ui_control::validate_actions(world)?;
    animation::initialize(world, context)?;
    morph_animation::initialize(world, context)?;
    rig::initialize(world, context)?;
    animation_machine::initialize(world)?;
    animation_blend::initialize(world)?;
    animation_controller::initialize(world)?;
    motion_warp::initialize(world)?;
    sequence::initialize(world, context)?;
    transform_constraints::initialize(world)?;
    camera::initialize(world, context)?;
    audio::initialize(world, context)?;
    audio_mixer::initialize(world, context)?;
    particles::initialize(world, context)?;
    gpu_particles::initialize(world, context)?;
    trails::initialize(world, context)?;
    sprite_animation::initialize(world, context)?;
    tile_animation::initialize(world, context)?;
    for id in world.query::<UiElement>() {
        if world.get::<UiState>(&id).is_some() {
            continue;
        }
        let element = world.get::<UiElement>(&id).unwrap().clone();
        let resource = element
            .binding
            .as_ref()
            .map(|binding| world.resource_json(&binding.resource))
            .transpose()?;
        world.insert(
            &id,
            UiState {
                text: ui_locale::world_localization(world, &id)?.map_or_else(
                    || ui::resolve_ui_text(&element, resource.as_ref()),
                    |report| Ok(report.text),
                )?,
                visible: element.visible,
            },
        )?;
    }
    Ok(())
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
