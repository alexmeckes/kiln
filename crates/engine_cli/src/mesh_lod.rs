//! Validate every immutable representation, including dormant streamed levels.
use crate::CliError;
use engine_assets::CharacterAsset;
use serde_json::json;
use std::collections::BTreeSet;
pub(crate) fn validate(
    scene: &engine_model::Scene,
    read: &impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    let mut checked = BTreeSet::new();
    for (id, e) in &scene.entities {
        let Some(value) = e.components.get("engine.mesh_lod@1") else {
            continue;
        };
        let lod: engine_model::MeshLodDefinition =
            serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
        if e.components
            .get("engine.material@1")
            .is_some_and(|m| m["alpha_mode"] == "blend")
        {
            return Err(CliError::new(
                "mesh_lod_material",
                "Mesh detail transitions require opaque or masked materials",
                json!({"entity":id}),
            ));
        }
        for level in lod.levels {
            if !checked.insert((level.asset.clone(), level.node_index)) {
                continue;
            }
            let bytes = read(&level.asset)?;
            if bytes.len() > 32 * 1024 * 1024 {
                return Err(CliError::new(
                    "mesh_lod_capacity",
                    "Mesh detail asset exceeds32MiB",
                    json!({"asset":level.asset}),
                ));
            }
            let asset = CharacterAsset::parse(&bytes).map_err(|d| {
                CliError::new(
                    "mesh_lod_asset",
                    "Mesh detail asset rejected",
                    json!({"asset":level.asset,"diagnostics":d}),
                )
            })?;
            if !asset.skins.is_empty()
                || !asset.clips.is_empty()
                || asset.primitives.iter().any(|p| {
                    !p.morph_targets.is_empty()
                        || p.material.alpha_mode == engine_assets::AlphaMode::Blend
                })
                || level
                    .node_index
                    .is_some_and(|n| !asset.primitives.iter().any(|p| p.node == n as usize))
            {
                return Err(CliError::new(
                    "mesh_lod_asset",
                    "Mesh detail requires static opaque/masked unskinned geometry and an existing node",
                    json!({"asset":level.asset,"entity":id}),
                ));
            }
        }
    }
    Ok(())
}
