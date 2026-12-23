//! Authored skin bindings contain entity identities, never renderer handles.
//! The asset supplies inverse bind matrices; snapshots supply joint world poses.
use crate::{Component, EngineBuilder, EngineWorld, Mesh, Transform};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

pub const SKIN: &str = "engine.skin@1";

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Skin {
    pub skin_index: u32,
    /// Ordered exactly like the source glTF skin's joint list.
    pub joints: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderSkin {
    pub skin_index: u32,
    pub joint_world_matrices: Vec<[[f32; 4]; 4]>,
}

fn validate(skin: &Skin) -> Result<(), String> {
    let unique: BTreeSet<_> = skin.joints.iter().collect();
    if skin.skin_index >= 32
        || skin.joints.is_empty()
        || skin.joints.len() > 64
        || unique.len() != skin.joints.len()
        || skin
            .joints
            .iter()
            .any(|id| !engine_model::is_canonical_uuid(id))
    {
        return Err(
            "A skin needs 1..64 unique canonical joint UUIDs and a skin index below 32".into(),
        );
    }
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<Skin>(SKIN, json!({
        "requires":["engine.transform3d@1", "engine.mesh@1"],
        "entity_references":["/joints"],
        "description":"Ordered glTF skin joint bindings. Mesh must select a source node; Project validates the asset skin and palette size.",
        "fields":{
            "skin_index":{"type":"integer","minimum":0,"maximum":31},
            "joints":{"type":"array","min_length":1,"max_length":64,"items":{"type":"string","format":"uuid"}}
        }
    }), validate)?;
    builder
        .model_registry_mut()
        .register_scene_validator(SKIN, validate_scene)
}

fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for (id, entity) in &scene.entities {
        let Some(skin) = entity
            .components
            .get(SKIN)
            .and_then(|v| Skin::deserialize(v).ok())
        else {
            continue;
        };
        let path = format!("/entities/{id}/components/{SKIN}");
        if !entity
            .components
            .get("engine.mesh@1")
            .and_then(|v| Mesh::deserialize(v).ok())
            .is_some_and(|mesh| mesh.node_index.is_some())
        {
            errors.push(Diagnostic::new(
                "skin_mesh_node",
                &path,
                "A skin requires an explicitly selected glTF mesh node",
            ));
        }
        for (index, joint) in skin.joints.iter().enumerate() {
            if !scene
                .entities
                .get(joint)
                .is_some_and(|e| e.components.contains_key("engine.transform3d@1"))
            {
                errors.push(Diagnostic::new(
                    "skin_joint_missing",
                    format!("{path}/joints/{index}"),
                    "Skin joint must reference an entity with a transform",
                ));
            }
        }
    }
    errors
}

pub(crate) fn presentation(world: &EngineWorld, id: &str) -> Result<Option<RenderSkin>, String> {
    let mut slot = None;
    presentation_into(world, id, &mut slot)?;
    Ok(slot.map(|boxed| *boxed))
}

pub(crate) fn presentation_into(
    world: &EngineWorld,
    id: &str,
    dst: &mut Option<Box<RenderSkin>>,
) -> Result<(), String> {
    let Some(skin) = world.get::<Skin>(id) else {
        *dst = None;
        return Ok(());
    };
    let mut target = match dst.take() {
        Some(mut boxed) => {
            boxed.joint_world_matrices.clear();
            boxed
        }
        None => Box::new(RenderSkin {
            skin_index: skin.skin_index,
            joint_world_matrices: Vec::with_capacity(skin.joints.len()),
        }),
    };
    target.skin_index = skin.skin_index;
    for joint in &skin.joints {
        if world.get::<Transform>(joint).is_none() {
            return Err(format!("Skin {id} references missing joint {joint}"));
        }
        target
            .joint_world_matrices
            .push(world.world_matrix(joint)?.to_cols_array_2d());
    }
    *dst = Some(target);
    Ok(())
}
