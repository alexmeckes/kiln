//! Image-driven authoring under original observations, shared by every transport.
use super::*;
use crate::authoring::AuthoringObservation;
use engine_assets::{SpriteRigFrame, SpriteRigOptions};
use engine_core::{SpriteVertex2d, Transform};
use engine_features::{AnimationProperty, Joint, JointTrack, Keyframe, Rig, RigClip};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpriteRigRequest {
    pub entity: String,
    #[serde(default)]
    pub options: SpriteRigOptions,
    pub document_revision: String,
    pub validation_catalog: String,
}
pub(super) fn prepare(
    project: &dyn crate::authoring::AuthoringHost,
    loaded: &AuthoringObservation,
    input: SpriteRigRequest,
    result: &mut Value,
) -> Result<(), CliError> {
    if let Some(details) = loaded.guard_conflict(
        Some(&input.document_revision),
        Some(&input.validation_catalog),
    ) {
        return Err(CliError::new(
            "sprites_conflict",
            "Reconsider sprite rig against changed source/application",
            details,
        ));
    }
    let source = loaded
        .model
        .entities
        .get(&input.entity)
        .ok_or_else(|| sprite_error("Unknown sprite"))?;
    if [
        engine_core::SPRITE_SKIN2D,
        engine_features::RIG,
        SPRITE_ANIMATION,
    ]
    .iter()
    .any(|key| source.components.contains_key(*key))
    {
        return Err(sprite_error(
            "Automatic rig preparation requires a static sprite without an existing rig/skin; no implicit rebind or frame replacement",
        ));
    }
    let sprite: engine_core::Sprite = serde_json::from_value(
        source
            .components
            .get("engine.sprite@1")
            .cloned()
            .ok_or_else(|| sprite_error("Sprite required"))?,
    )
    .map_err(crate::serialization_error)?;
    let bytes = {
        let _guard = project.observation_guard()?;
        project.asset_bytes(&sprite.texture)?
    };
    let info =
        engine_assets::inspect_texture(&bytes).map_err(|e| sprite_error(format!("{e:?}")))?;
    let dims = [info.width, info.height, info.width, info.height];
    let mut bounds = [0u32; 4];
    for i in 0..4 {
        let value = f64::from(sprite.uv_rect[i]) * f64::from(dims[i]);
        let rounded = value.round();
        if (value - rounded).abs() > 0.001 || rounded < 0. || rounded > f64::from(dims[i]) {
            return Err(sprite_error(
                "Sprite rig UV frame must resolve to exact bounded source pixels",
            ));
        }
        bounds[i] = rounded as u32;
    }
    if bounds[2] <= bounds[0] || bounds[3] <= bounds[1] {
        return Err(sprite_error("Sprite frame must have positive pixel extent"));
    }
    let frame = SpriteRigFrame {
        pixel_rect: [
            bounds[0],
            bounds[1],
            bounds[2] - bounds[0],
            bounds[3] - bounds[1],
        ],
        size: sprite.size,
        anchor: sprite.anchor,
        flip: [sprite.flip_x, sprite.flip_y],
    };
    let prepared =
        engine_assets::prepare_sprite_rig(&bytes, &frame, &input.options).map_err(sprite_error)?;
    let mut candidate = loaded.model.clone();
    let mut entities = BTreeMap::new();
    let mut ids = Vec::new();
    let mut previous = [0.; 2];
    for (index, position) in prepared.bone_positions.iter().enumerate() {
        let hash = Sha256::digest(format!("engine.sprite-chain@1:{}:{index}", input.entity));
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&hash[..16]);
        bytes[6] = (bytes[6] & 15) | 0x80;
        bytes[8] = (bytes[8] & 63) | 0x80;
        let id = uuid::Uuid::from_bytes(bytes).to_string();
        if candidate.entities.contains_key(&id) {
            return Err(sprite_error("Generated sprite bone UUID already exists"));
        }
        let rest = Transform {
            translation: [position[0] - previous[0], position[1] - previous[1], 0.],
            ..Default::default()
        };
        let joint = Joint {
            rig: input.entity.clone(),
            name: format!("bone_{index}"),
            rest: rest.clone(),
        };
        let entity = engine_model::EntityDef {
            label: format!("Sprite bone {index}"),
            parent: Some(ids.last().cloned().unwrap_or_else(|| input.entity.clone())),
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), wire_value(&rest)?),
                (engine_features::JOINT.into(), wire_value(&joint)?),
            ]),
        };
        entities.insert(id.clone(), entity.clone());
        candidate.entities.insert(id.clone(), entity);
        ids.push(id);
        previous = *position;
    }
    let [x, y] = prepared.bone_positions[0];
    let rig = Rig {
        autoplay: None,
        clips_asset: None,
        clips: BTreeMap::from([(
            "rest".into(),
            RigClip {
                duration_ticks: 60,
                looped: false,
                tracks: vec![JointTrack {
                    joint: "bone_0".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![x, y, 0.],
                        },
                        Keyframe {
                            tick: 60,
                            value: vec![x, y, 0.],
                        },
                    ],
                }],
                markers: vec![],
            },
        )])
        .into(),
    };
    let rig = wire_value(&rig)?;
    candidate
        .entities
        .get_mut(&input.entity)
        .unwrap()
        .components
        .insert(engine_features::RIG.into(), rig.clone());
    let vertices = prepared
        .vertices
        .iter()
        .map(|v| SpriteVertex2d {
            position: v.position,
            uv: v.uv,
            joints: v.joints,
            weights: v.weights,
        })
        .collect();
    let skin = engine_core::prepare_sprite_skin2d(
        &candidate,
        &input.entity,
        ids,
        vertices,
        prepared.triangles.clone(),
    )
    .map_err(sprite_error)?;
    let skin = wire_value(&skin)?;
    candidate
        .entities
        .get_mut(&input.entity)
        .unwrap()
        .components
        .insert(engine_core::SPRITE_SKIN2D.into(), skin.clone());
    super::validate_sprite_candidate(project, &candidate)?;
    let mut operations = Vec::new();
    for (id, entity) in &entities {
        operations.push(json!({"op":"entity.create","document_id":loaded.document_id,"entity_id":id,"entity":entity}));
    }
    for (component, value) in [
        (engine_features::RIG, rig),
        (engine_core::SPRITE_SKIN2D, skin),
    ] {
        operations.push(json!({"op":"component.add","document_id":loaded.document_id,"entity_id":input.entity,"component":component,"value":value}));
    }
    result["preparation_hash"] = json!(
        engine_core::canonical_hash(&(
            &loaded.document_revision,
            &loaded.validation_catalog,
            &input,
            &sprite.texture,
            &prepared
        ))
        .map_err(crate::runtime_error)?
    );
    result["preparation"] = wire_value(&prepared)?;
    result["entities"] = wire_value(&entities)?;
    result["operations"] = json!(operations);
    result["algorithm"] = json!("engine.sprite-alpha-chain@1");
    result["review_required"] = json!(true);
    result["limits"] = json!(
        "One connected occupied grid; PCA or explicit axis; centroid bands form a chain. Coarse alpha grid triangulation and nearest-segment weights, not limb/anatomical inference or exact contour tracing. No automatic publication or live animation sampling."
    );
    Ok(())
}
