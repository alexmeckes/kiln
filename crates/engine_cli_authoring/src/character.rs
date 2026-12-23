//! Asset inspection and deterministic, reviewable character authoring fragments.
//! Preparation never writes a scene. Callers combine the returned entities with
//! their observed scene and submit the existing guarded `apply` transaction.
use crate::{CliError, authoring::AuthoringHost, wire_value};
use engine_assets::{CharacterAsset, TransformProperty};
use engine_core::{Mesh, Skin, Transform};
use engine_features::{AnimationProperty, Joint, JointTrack, Keyframe, Rig, RigClip};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[path = "character_controllable.rs"]
mod controllable;
#[path = "character_game_flow.rs"]
mod game_flow;
#[path = "character_interaction.rs"]
mod interaction;
pub use game_flow::GameFlowRecipeOptions;
pub use interaction::InteractionRecipeOptions;
#[path = "character_ragdoll.rs"]
mod ragdoll;
#[path = "character_retarget.rs"]
mod retarget;
pub use engine_assets::RetargetClipSelection as ClipSelection;

#[cfg(feature = "physics3d")]
use engine_physics::RagdollFitOptions;
#[cfg(not(feature = "physics3d"))]
type RagdollFitOptions = Value;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum CharacterRequest {
    PrepareGameFlow {
        scene: String,
        document_revision: String,
        validation_catalog: String,
        options: GameFlowRecipeOptions,
    },
    ValidateGameFlow {
        scene: String,
    },
    PrepareInteraction {
        scene: String,
        document_revision: String,
        validation_catalog: String,
        options: InteractionRecipeOptions,
    },
    ValidateInteraction {
        scene: String,
    },
    PrepareControllable {
        scene: String,
        document_revision: String,
        validation_catalog: String,
        options: engine_runtime::recipes::CharacterRecipeOptions,
    },
    ValidateControllable {
        scene: String,
    },
    FitRagdoll {
        scene: String,
        rig: String,
        document_revision: String,
        validation_catalog: String,
        #[serde(default)]
        options: RagdollFitOptions,
    },
    SimplifyMesh {
        asset_id: String,
        node: usize,
        primitive: usize,
        options: engine_assets::simplify::SimplifyOptions,
    },
    MapRig {
        source_asset_id: String,
        target_asset_id: String,
        source_skin: usize,
        target_skin: usize,
    },
    Inspect {
        asset_id: String,
    },
    Prepare {
        asset_id: String,
        root_id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        transform: Transform,
        /// Empty imports all source clips; null sources create explicit rest poses.
        #[serde(default)]
        clips: BTreeMap<String, ClipSelection>,
        #[serde(default)]
        autoplay: Option<String>,
    },
    Retarget {
        source_asset_id: String,
        target_asset_id: String,
        root_id: String,
        mapping: Vec<engine_assets::RetargetMapping>,
        #[serde(default)]
        calibration: Vec<engine_assets::AnatomicalCalibration>,
        translation: engine_assets::TranslationPolicy,
        clips: BTreeMap<String, ClipSelection>,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        transform: Transform,
        #[serde(default)]
        autoplay: Option<String>,
    },
}

pub fn request_schema() -> Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            let identity = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
            let mut schema = json!({"oneOf":[
                {"type":"object","additionalProperties":false,"required":["operation","asset_id"],"properties":{
                    "operation":{"const":"inspect"},"asset_id":identity}},
                {"type":"object","additionalProperties":false,"required":["operation","asset_id","root_id"],"properties":{
                    "operation":{"const":"prepare"},"asset_id":identity,"root_id":{"type":"string","format":"uuid"},
                    "parent":{"type":["string","null"],"format":"uuid"},"transform":{"type":"object","description":"engine.transform3d@1; defaults to identity"},
                    "clips":{"type":"object","maxProperties":32,"description":"Alias to source selection; empty imports all source clips.","additionalProperties":{
                        "type":"object","additionalProperties":false,"required":["source"],"properties":{
                            "source":{"type":["string","null"],"description":"Exact inspected source clip name, or null for an explicit rest pose"},"looped":{"type":"boolean","default":false}}}},
                    "autoplay":{"type":["string","null"],"description":"Prepared clip alias to play at startup"}
                }}
            ]});
            let variants = schema["oneOf"].as_array_mut().unwrap();
            variants.push(retarget::request_schema());
            variants.push(json!({"type":"object","additionalProperties":false,"required":["operation","source_asset_id","target_asset_id","source_skin","target_skin"],"properties":{"operation":{"const":"map_rig"},"source_asset_id":identity,"target_asset_id":identity,"source_skin":{"type":"integer","minimum":0,"maximum":31},"target_skin":{"type":"integer","minimum":0,"maximum":31}}}));
            variants.push(json!({"type":"object","additionalProperties":false,"required":["operation","asset_id","node","primitive","options"],"properties":{"operation":{"const":"simplify_mesh"},"asset_id":identity,"node":{"type":"integer","minimum":0},"primitive":{"type":"integer","minimum":0},"options":{"type":"object","additionalProperties":false,"required":["target_triangles","max_error"],"properties":{"target_triangles":{"type":"integer","minimum":1,"maximum":4096},"max_error":{"type":"number","minimum":0,"maximum":1000}}}}}));
            variants.push(json!({"type":"object","additionalProperties":false,"required":["operation","scene","rig","document_revision","validation_catalog"],"properties":{"operation":{"const":"fit_ragdoll"},"scene":{"type":"string"},"rig":{"type":"string","format":"uuid"},"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},"options":{"type":"object","additionalProperties":false,"properties":{"total_mass":{"type":"number","minimum":0.1,"maximum":100000,"default":70},"radius_ratio":{"type":"number","minimum":0.01,"maximum":0.5,"default":0.15},"minimum_radius":{"type":"number","minimum":0.005,"maximum":2,"default":0.03},"maximum_radius":{"type":"number","minimum":0.005,"maximum":2,"default":0.3},"terminal_radius":{"type":"number","minimum":0.005,"maximum":2,"default":0.08},"tails":{"type":"object","maxProperties":32,"additionalProperties":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-10,"maximum":10}}}}}}}));
            variants.extend(controllable::request_schemas());
            variants.extend(interaction::schemas());
            variants.extend(game_flow::schemas());
            schema
        })
        .clone()
}

fn invalid(message: impl Into<String>, details: Value) -> CliError {
    CliError::new("character_invalid", message, details)
}

fn parse(
    project: &dyn crate::authoring::AuthoringHost,
    asset_id: &str,
) -> Result<CharacterAsset, CliError> {
    CharacterAsset::parse(&project.asset_bytes(asset_id)?).map_err(|diagnostics| {
        CliError::new(
            "character_import_failed",
            "Asset cannot be imported as a character",
            json!({"asset_id":asset_id,"diagnostics":diagnostics}),
        )
    })
}

/// Stable source-node identity survives renaming and clip selection changes.
pub fn node_id(root_id: &str, index: usize) -> Result<String, CliError> {
    let root = uuid::Uuid::parse_str(root_id).map_err(|_| {
        invalid(
            "Character root must be a canonical UUID",
            json!({"root_id":root_id}),
        )
    })?;
    if root.hyphenated().to_string() != root_id {
        return Err(invalid(
            "Character root must be a canonical UUID",
            json!({"root_id":root_id}),
        ));
    }
    let mut hash = Sha256::new();
    hash.update(b"engine-character-node-v1\0");
    hash.update(root.as_bytes());
    hash.update((index as u64).to_le_bytes());
    let mut bytes: [u8; 16] = hash.finalize()[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(uuid::Uuid::from_bytes(bytes).hyphenated().to_string())
}

pub fn character(
    project: &dyn AuthoringHost,
    request: CharacterRequest,
) -> Result<Value, CliError> {
    // Legacy asset fragments defer whole-scene validation to apply. Observed
    // recipes validate their complete candidate here without running startup.
    let observed = matches!(
        &request,
        CharacterRequest::Retarget { .. }
            | CharacterRequest::PrepareGameFlow { .. }
            | CharacterRequest::ValidateGameFlow { .. }
            | CharacterRequest::PrepareInteraction { .. }
            | CharacterRequest::ValidateInteraction { .. }
            | CharacterRequest::PrepareControllable { .. }
            | CharacterRequest::ValidateControllable { .. }
            | CharacterRequest::MapRig { .. }
            | CharacterRequest::SimplifyMesh { .. }
            | CharacterRequest::FitRagdoll { .. }
    );
    let dispatch = if observed {
        project.dispatch_read_only("character", wire_value(&request)?)
    } else {
        project.dispatch("character", wire_value(&request)?)
    };
    if let Some(result) = dispatch {
        return result;
    }
    #[cfg(not(feature = "physics2d"))]
    if matches!(
        &request,
        CharacterRequest::PrepareGameFlow { .. }
            | CharacterRequest::ValidateGameFlow { .. }
            | CharacterRequest::PrepareInteraction { .. }
            | CharacterRequest::ValidateInteraction { .. }
            | CharacterRequest::PrepareControllable { .. }
            | CharacterRequest::ValidateControllable { .. }
    ) {
        return Err(CliError::new(
            "feature_disabled",
            "Local 2D character recipes require 2D physics. Enable build.physics2d in engine.toml and rebuild the project",
            json!({"feature":"physics2d", "setting":"build.physics2d"}),
        ));
    }
    // Retarget preparation must not recover a pending durable write while
    // reporting a read-only result. Legacy inspect/prepare keep their contract.
    let _guard = if observed {
        project.observation_guard()?
    } else {
        project.authored_guard()?
    };
    match request {
        CharacterRequest::PrepareGameFlow {
            scene,
            document_revision,
            validation_catalog,
            options,
        } => game_flow::prepare(
            project,
            &scene,
            &document_revision,
            &validation_catalog,
            options,
        ),
        CharacterRequest::ValidateGameFlow { scene } => game_flow::validate(project, &scene),
        CharacterRequest::PrepareInteraction {
            scene,
            document_revision,
            validation_catalog,
            options,
        } => interaction::prepare(
            project,
            &scene,
            &document_revision,
            &validation_catalog,
            options,
        ),
        CharacterRequest::ValidateInteraction { scene } => interaction::validate(project, &scene),
        CharacterRequest::PrepareControllable {
            scene,
            document_revision,
            validation_catalog,
            options,
        } => controllable::prepare(
            project,
            &scene,
            &document_revision,
            &validation_catalog,
            options,
        ),
        CharacterRequest::ValidateControllable { scene } => controllable::validate(project, &scene),
        CharacterRequest::FitRagdoll {
            scene,
            rig,
            document_revision,
            validation_catalog,
            options,
        } => ragdoll::prepare(
            project,
            &scene,
            &rig,
            &document_revision,
            &validation_catalog,
            options,
        ),
        CharacterRequest::SimplifyMesh {
            asset_id,
            node,
            primitive,
            options,
        } => {
            let prepared = engine_assets::simplify::prepare(
                &project.asset_bytes(&asset_id)?,
                node,
                primitive,
                &options,
            )
            .map_err(|error| invalid(error, json!({"asset_id":asset_id})))?;
            if prepared.glb.len() > 2 * 1024 * 1024 {
                return Err(invalid(
                    "Prepared mesh exceeds2MiB response budget; select a smaller source/material payload",
                    json!({"bytes":prepared.glb.len()}),
                ));
            }
            let hash = format!("{:x}", Sha256::digest(&prepared.glb));
            let mut hex = String::with_capacity(prepared.glb.len() * 2);
            use std::fmt::Write;
            for byte in &prepared.glb {
                write!(&mut hex, "{byte:02x}").unwrap();
            }
            Ok(
                json!({"read_only":true,"source_asset":asset_id,"asset_id":hash,"glb_hex":hex,"report":prepared.report,
                    "publication":"Import immutable GLB bytes, then apply the mesh or mesh_lod component with the destination's original document/catalog guards. Output has node_index0 and one primitive."}),
            )
        }
        CharacterRequest::MapRig {
            source_asset_id,
            target_asset_id,
            source_skin,
            target_skin,
        } => {
            let failed = |diagnostics| {
                CliError::new(
                    "character_mapping_failed",
                    "Cannot propose the selected rig mapping",
                    json!({"diagnostics":diagnostics}),
                )
            };
            let source = engine_assets::rig_mapping::RigMappingSource::from_asset(
                parse(project, &source_asset_id)?,
                source_skin,
            )
            .map_err(|d| failed(vec![d]))?;
            let target = engine_assets::rig_mapping::RigMappingSource::from_asset(
                parse(project, &target_asset_id)?,
                target_skin,
            )
            .map_err(|d| failed(vec![d]))?;
            let proposal = engine_assets::rig_mapping::propose(&source, &target).map_err(failed)?;
            let hash = engine_core::canonical_hash(&(
                &source_asset_id,
                &target_asset_id,
                source_skin,
                target_skin,
                &proposal,
            ))
            .map_err(crate::runtime_error)?;
            Ok(
                json!({"operation":"map_rig","read_only":true,"source_asset_id":source_asset_id,"target_asset_id":target_asset_id,"source_skin":source_skin,"target_skin":target_skin,"validation_catalog":crate::store::catalog_revision(),"proposal_hash":hash,"proposal":proposal,"write_contract":"Review every proposed mapping and unresolved joint. Copy the reviewed mapping into explicit retarget preparation with an explicit translation policy. Publish the target fragment using the destination scene's original guards; mapping proposals never write source."}),
            )
        }

        CharacterRequest::Retarget {
            source_asset_id,
            target_asset_id,
            root_id,
            mapping,
            calibration,
            translation,
            clips,
            parent,
            transform,
            autoplay,
        } => retarget::prepare(
            project,
            retarget::Preparation {
                source_asset_id,
                target_asset_id,
                root_id,
                parent,
                transform,
                autoplay,
                request: engine_assets::RetargetRequest {
                    mapping,
                    calibration,
                    translation,
                    clips,
                },
            },
        ),
        CharacterRequest::Inspect { asset_id } => {
            let asset = parse(project, &asset_id)?;
            Ok(json!({"asset_id":asset_id,"summary":asset.inspect(),
                "nodes":wire_value(&asset.nodes)?,"skins":wire_value(&asset.skins)?,
                "materials":asset.primitives.iter().map(|p| json!({"node":p.node,"primitive":p.primitive,"material":p.material})).collect::<Vec<_>>(),
                "authoring":{"node_identity":"source_index","joint_name":"node_INDEX","tick_hz":60,"max_nodes_per_rig":128,"prepare_writes_scene":false}
            }))
        }
        CharacterRequest::Prepare {
            asset_id,
            root_id,
            parent,
            transform,
            clips,
            autoplay,
        } => {
            let asset = parse(project, &asset_id)?;
            let entities = prepare(
                &asset, &asset_id, &root_id, parent, transform, clips, autoplay,
            )?;
            Ok(
                json!({"asset_id":asset_id,"root_id":root_id,"entities":wire_value(&entities)?,
                    "node_entities":asset.nodes.iter().map(|node| Ok((node.index.to_string(),node_id(&root_id,node.index)?))).collect::<Result<BTreeMap<_,_>,CliError>>()?,
                    "summary":asset.inspect(),"write_contract":"Merge this fragment into an observed scene and submit engine_apply with the observed document_revision and validation_catalog. Preparation is read-only; it does not overwrite existing entities."}),
            )
        }
    }
}

pub fn prepare(
    asset: &CharacterAsset,
    asset_id: &str,
    root_id: &str,
    parent: Option<String>,
    transform: Transform,
    mut selection: BTreeMap<String, ClipSelection>,
    autoplay: Option<String>,
) -> Result<BTreeMap<String, EntityDef>, CliError> {
    node_id(root_id, 0)?;
    if let Some(parent) = &parent {
        node_id(parent, 0)?;
        if parent == root_id {
            return Err(invalid(
                "Character root cannot parent itself",
                json!({"root_id":root_id}),
            ));
        }
    }
    if asset.nodes.is_empty() || asset.nodes.len() > 128 {
        return Err(invalid(
            "Character rig requires 1..128 authored nodes",
            json!({"nodes":asset.nodes.len()}),
        ));
    }
    if selection.is_empty() {
        selection = asset
            .clips
            .iter()
            .map(|clip| {
                (
                    clip.name.clone(),
                    ClipSelection {
                        source: Some(clip.name.clone()),
                        looped: true,
                    },
                )
            })
            .collect();
        if selection.is_empty() {
            selection.insert(
                "rest".into(),
                ClipSelection {
                    source: None,
                    looped: true,
                },
            );
        }
    }
    let mut morph_animations = BTreeMap::new();
    for primitive in &asset.primitives {
        if primitive.morph_weights.is_empty() || morph_animations.contains_key(&primitive.node) {
            continue;
        }
        let mut morph_clips = BTreeMap::new();
        for (alias, chosen) in &selection {
            let source = chosen
                .source
                .as_ref()
                .map(|name| {
                    asset
                        .clips
                        .iter()
                        .find(|clip| &clip.name == name)
                        .ok_or_else(|| {
                            invalid("Selected source clip does not exist", json!({"clip":name}))
                        })
                })
                .transpose()?;
            let duration = source.map_or(60, |clip| clip.duration_ticks);
            let track = source.and_then(|clip| {
                clip.morph_tracks
                    .iter()
                    .find(|track| track.node == primitive.node)
            });
            let keys = track.map_or_else(
                || {
                    vec![Keyframe {
                        tick: 0,
                        value: primitive.morph_weights.clone(),
                    }]
                },
                |track| {
                    track
                        .samples
                        .iter()
                        .enumerate()
                        .map(|(tick, weights)| Keyframe {
                            tick: tick as u32,
                            value: weights.clone(),
                        })
                        .collect()
                },
            );
            morph_clips.insert(
                alias.clone(),
                engine_features::MorphClip {
                    duration_ticks: duration,
                    looped: chosen.looped,
                    keys,
                },
            );
        }
        let animation = engine_features::MorphAnimation {
            rest_weights: primitive.morph_weights.clone(),
            clips: morph_clips,
            autoplay: autoplay.clone(),
        };
        engine_features::validate_morph_animation(&animation)
            .map_err(|message| invalid(message, json!({"node":primitive.node})))?;
        morph_animations.insert(primitive.node, animation);
    }
    let mut clips = BTreeMap::new();
    for (name, chosen) in selection {
        let clip = match chosen.source {
            Some(source) => {
                let source_clip = asset.clips.iter().find(|clip| clip.name == source)
                    .ok_or_else(|| invalid("Selected source clip does not exist", json!({"clip":source,"available":asset.clips.iter().map(|c| &c.name).collect::<Vec<_>>()})))?;
                let mut baked = baked_clip(source_clip, chosen.looped);
                if baked.tracks.is_empty() {
                    // A facial-only clip still owns the rig clock; retain a
                    // constant joint pose without inventing source motion.
                    let node = &asset.nodes[0];
                    baked.tracks.push(JointTrack {
                        joint: format!("node_{}", node.index),
                        property: AnimationProperty::Translation,
                        keys: vec![Keyframe {
                            tick: 0,
                            value: node.local.translation.to_vec(),
                        }],
                    });
                }
                baked
            }
            None => RigClip {
                duration_ticks: 60,
                looped: chosen.looped,
                tracks: vec![JointTrack {
                    joint: format!("node_{}", asset.nodes[0].index),
                    property: AnimationProperty::Translation,
                    keys: vec![Keyframe {
                        tick: 0,
                        value: asset.nodes[0].local.translation.to_vec(),
                    }],
                }],
                markers: vec![],
            },
        };
        for (index, track) in clip.tracks.iter().enumerate() {
            if track.keys.len() > 4096 {
                return Err(invalid(
                    "Baked track exceeds the runtime key limit; trim the source clip before importing",
                    json!({
                        "path":format!("/clips/{}/tracks/{index}",name.replace('~',"~0").replace('/',"~1")),
                        "joint":track.joint,"actual_keys":track.keys.len(),"maximum_keys":4096
                    }),
                ));
            }
        }
        clips.insert(name, clip);
    }
    let rig = Rig {
        clips: clips.into(),
        clips_asset: None,
        autoplay,
    };
    engine_features::validate_rig(&rig)
        .map_err(|message| invalid(message, json!({"root_id":root_id})))?;
    prepare_rig(
        asset,
        asset_id,
        root_id,
        parent,
        transform,
        PreparedRigAnimation {
            rig,
            morph_animations,
        },
    )
}

fn baked_clip(source: &engine_assets::AnimationClip, looped: bool) -> RigClip {
    RigClip {
        duration_ticks: source.duration_ticks,
        looped,
        tracks: source
            .tracks
            .iter()
            .map(|track| {
                let (property, width) = match track.property {
                    TransformProperty::Translation => (AnimationProperty::Translation, 3),
                    TransformProperty::Rotation => (AnimationProperty::Rotation, 4),
                    TransformProperty::Scale => (AnimationProperty::Scale, 3),
                };
                // Reduce only exact constant channels; retain every nonconstant 60Hz
                // sample, including baked STEP/CUBICSPLINE and retargeted endpoints.
                let keys = if track.samples.is_empty() {
                    Vec::new()
                } else if track.samples.iter().all(|v| *v == track.samples[0]) {
                    let mut out = Vec::with_capacity(track.samples.len().min(2));
                    out.push(Keyframe {
                        tick: 0,
                        value: track.samples[0][..width].to_vec(),
                    });
                    if track.samples.len() > 1 {
                        let last = track.samples.len() - 1;
                        out.push(Keyframe {
                            tick: last as u32,
                            value: track.samples[last][..width].to_vec(),
                        });
                    }
                    out
                } else {
                    track
                        .samples
                        .iter()
                        .enumerate()
                        .map(|(tick, value)| Keyframe {
                            tick: tick as u32,
                            value: value[..width].to_vec(),
                        })
                        .collect()
                };
                JointTrack {
                    joint: format!("node_{}", track.node),
                    property,
                    keys,
                }
            })
            .collect(),
        markers: vec![],
    }
}

struct PreparedRigAnimation {
    rig: Rig,
    morph_animations: BTreeMap<usize, engine_features::MorphAnimation>,
}
fn prepare_rig(
    asset: &CharacterAsset,
    asset_id: &str,
    root_id: &str,
    parent: Option<String>,
    transform: Transform,
    animation: PreparedRigAnimation,
) -> Result<BTreeMap<String, EntityDef>, CliError> {
    let PreparedRigAnimation {
        rig,
        morph_animations,
    } = animation;
    node_id(root_id, 0)?;
    if let Some(parent) = &parent {
        node_id(parent, 0)?;
        if parent == root_id {
            return Err(invalid(
                "Character root cannot parent itself",
                json!({"root_id":root_id}),
            ));
        }
    }
    engine_features::validate_rig(&rig)
        .map_err(|message| invalid(message, json!({"root_id":root_id})))?;
    let mut entities = BTreeMap::new();
    entities.insert(
        root_id.into(),
        EntityDef {
            label: "Imported character".into(),
            parent: parent.clone(),
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), wire_value(&transform)?),
                ("engine.rig@1".into(), wire_value(&rig)?),
            ]),
        },
    );
    for node in &asset.nodes {
        let id = node_id(root_id, node.index)?;
        let rest = Transform {
            translation: node.local.translation,
            rotation: node.local.rotation,
            scale: node.local.scale,
        };
        let mut components = BTreeMap::from([
            ("engine.transform3d@1".into(), wire_value(&rest)?),
            (
                "engine.joint@1".into(),
                wire_value(&Joint {
                    rig: root_id.into(),
                    name: format!("node_{}", node.index),
                    rest,
                })?,
            ),
        ]);
        if node.mesh.is_some() && node.active {
            components.insert(
                "engine.mesh@1".into(),
                wire_value(&Mesh {
                    asset: asset_id.into(),
                    node_index: Some(node.index as u32),
                })?,
            );
            if let Some(primitive) = asset
                .primitives
                .iter()
                .find(|p| p.node == node.index && !p.morph_weights.is_empty())
            {
                components.insert(
                    engine_core::MORPH_WEIGHTS.into(),
                    wire_value(&engine_core::MorphWeights {
                        weights: primitive.morph_weights.clone(),
                    })?,
                );
                if let Some(animation) = morph_animations.get(&node.index) {
                    components.insert(
                        engine_features::MORPH_ANIMATION.into(),
                        wire_value(animation)?,
                    );
                }
            }
            if let Some(index) = node.skin {
                let skin = &asset.skins[index];
                components.insert(
                    "engine.skin@1".into(),
                    wire_value(&Skin {
                        skin_index: index as u32,
                        joints: skin
                            .joints
                            .iter()
                            .map(|n| node_id(root_id, *n))
                            .collect::<Result<Vec<_>, _>>()?,
                    })?,
                );
            }
        }
        entities.insert(
            id,
            EntityDef {
                label: node.name.clone(),
                parent: Some(
                    node.parent
                        .map(|index| node_id(root_id, index))
                        .transpose()?
                        .unwrap_or_else(|| root_id.into()),
                ),
                components,
            },
        );
    }
    // Validate a closed fragment; the external attachment parent is checked by
    // the caller's eventual guarded scene transaction, not guessed here.
    let saved_parent = entities.get_mut(root_id).unwrap().parent.take();
    let mut scene = Scene {
        schema_version: 1,
        id: node_id(root_id, u32::MAX as usize)?,
        label: "Character preparation".into(),
        entities,
    };
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    static GENERIC_REGISTRY: std::sync::OnceLock<engine_model::ComponentRegistry> =
        std::sync::OnceLock::new();
    let generic_registry = GENERIC_REGISTRY.get_or_init(|| {
        let mut generic = engine_core::EngineBuilder::new();
        generic
            .add_plugin(engine_features::FeaturesTypesPlugin)
            .expect("built-in FeaturesTypesPlugin registers");
        generic.model_registry().clone()
    });
    let mut diagnostics = scene.validate_with_registry(generic_registry);
    for (id, entity) in &scene.entities {
        for (name, value) in &entity.components {
            for mut error in registry.validate_component(name, value) {
                error.path = format!(
                    "/entities/{id}/components/{}{}",
                    name.replace('~', "~0").replace('/', "~1"),
                    error.path
                );
                diagnostics.push(error);
            }
        }
    }
    if !diagnostics.is_empty() {
        return Err(invalid(
            "Prepared character violates generic hierarchy or selected component constraints; whole-scene application rules run on apply",
            json!({"diagnostics":diagnostics}),
        ));
    }
    scene.entities.get_mut(root_id).unwrap().parent = saved_parent;
    Ok(scene.entities)
}

struct AuthoredBinding<'a> {
    entity_id: &'a str,
    node_index: u32,
    skin: Option<Skin>,
    morph_weights: Option<engine_core::MorphWeights>,
}

pub fn validate_bindings(
    project: &dyn crate::authoring::AuthoringHost,
    scene: &Scene,
) -> Result<(), CliError> {
    validate_bindings_with(scene, |id| project.asset_bytes(id))
}

/// Candidate import admission can resolve new immutable bytes in memory. This
/// keeps preparation read-only while using the same character validation.
pub fn validate_bindings_with(
    scene: &Scene,
    read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    // Retain only lightweight authored bindings. Each decoded asset (including
    // textures and sampled clips) is dropped before parsing the next one.
    let mut groups: BTreeMap<String, Vec<AuthoredBinding<'_>>> = BTreeMap::new();
    for (id, entity) in &scene.entities {
        let Some(mesh_value) = entity.components.get("engine.mesh@1") else {
            continue;
        };
        if mesh_value.get("node_index").is_none_or(Value::is_null) {
            continue;
        }
        let Ok(mesh) = Mesh::deserialize(mesh_value) else {
            continue;
        };
        let Some(index) = mesh.node_index else {
            continue;
        };
        let skin = entity
            .components
            .get("engine.skin@1")
            .map(Skin::deserialize)
            .transpose()
            .map_err(crate::serialization_error)?;
        groups.entry(mesh.asset).or_default().push(AuthoredBinding {
            entity_id: id,
            node_index: index,
            skin,
            morph_weights: entity
                .components
                .get(engine_core::MORPH_WEIGHTS)
                .map(engine_core::MorphWeights::deserialize)
                .transpose()
                .map_err(crate::serialization_error)?,
        });
    }
    for (asset_id, bindings) in groups {
        let asset = CharacterAsset::parse(&read_asset(&asset_id)?).map_err(|diagnostics| {
            CliError::new(
                "character_import_failed",
                "Asset cannot be imported as a character",
                json!({"asset_id":asset_id,"diagnostics":diagnostics}),
            )
        })?;
        for AuthoredBinding {
            entity_id: id,
            node_index: index,
            skin,
            morph_weights,
        } in bindings
        {
            let node = asset
                .nodes
                .get(index as usize)
                .filter(|node| node.active && node.mesh.is_some())
                .ok_or_else(|| {
                    invalid(
                        "Mesh selects an absent or inactive source mesh node",
                        json!({"entity_id":id,"node_index":index}),
                    )
                })?;
            if let Some(weights) = morph_weights {
                let expected = asset
                    .primitives
                    .iter()
                    .find(|p| p.node == index as usize)
                    .map_or(0, |p| p.morph_targets.len());
                if weights.weights.len() != expected {
                    return Err(invalid(
                        "Morph weight count must equal the selected source node target count",
                        json!({"entity_id":id,"node_index":index,"expected":expected,"actual":weights.weights.len()}),
                    ));
                }
            }
            match (node.skin, skin) {
                (None, None) => {}
                (Some(index), Some(skin))
                    if skin.skin_index as usize == index
                        && skin.joints.len() == asset.skins[index].joints.len() => {}
                _ => {
                    return Err(invalid(
                        "Skin binding must match the selected source node and its complete ordered joint palette",
                        json!({"entity_id":id,"node_index":index,"expected_skin":node.skin}),
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(all(test, not(feature = "physics2d")))]
mod disabled_recipe_tests {
    use super::*;
    struct StubHost(std::path::PathBuf);
    impl crate::authoring::AuthoringHost for StubHost {
        fn root(&self) -> &std::path::Path {
            &self.0
        }
        fn scene_path(&self, _: &str) -> Result<std::path::PathBuf, CliError> {
            unreachable!()
        }
        fn observation_guard(&self) -> Result<Box<dyn std::any::Any>, CliError> {
            unreachable!()
        }
        fn authored_guard(&self) -> Result<Box<dyn std::any::Any>, CliError> {
            unreachable!()
        }
        fn dispatch_read_only(&self, _: &str, _: Value) -> Option<Result<Value, CliError>> {
            None
        }
        fn dispatch(&self, _: &str, _: Value) -> Option<Result<Value, CliError>> {
            None
        }
        fn asset_bytes(&self, _: &str) -> Result<Vec<u8>, CliError> {
            unreachable!()
        }
        fn validate_assets(&self, _: &engine_model::Scene) -> Result<(), CliError> {
            unreachable!()
        }
        fn validate_assets_with(
            &self,
            _: &engine_model::Scene,
            _: &dyn Fn(&str) -> Result<Vec<u8>, CliError>,
        ) -> Result<(), CliError> {
            unreachable!()
        }
    }

    #[test]
    fn recipe_requests_report_disabled_feature_before_reading_scene() {
        let directory = tempfile::tempdir().unwrap();
        let project = StubHost(directory.path().to_path_buf());
        for operation in [
            "validate_controllable",
            "validate_interaction",
            "validate_game_flow",
        ] {
            let request =
                serde_json::from_value(json!({"operation":operation,"scene":"missing.scene.json"}))
                    .unwrap();
            let error = character(&project, request).unwrap_err();
            assert_eq!(error.code, "feature_disabled");
            assert_eq!(error.details["feature"], "physics2d");
        }
    }
}
