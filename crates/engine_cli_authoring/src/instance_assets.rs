//! Content admission validates every explicit population, even while dormant.
use crate::CliError;
use engine_model::instances::{
    INSTANCE_BURST, INSTANCE_SET, InstanceBurst, InstanceSet, InstanceTable, MAX_INSTANCES,
};
use serde_json::json;
use std::collections::BTreeMap;
pub fn validate(
    scene: &engine_model::Scene,
    read: &impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    let mut meshes = BTreeMap::new();
    let mut tables = BTreeMap::new();
    let mut total = 0usize;
    for (id, e) in &scene.entities {
        for name in [INSTANCE_SET, INSTANCE_BURST] {
            let Some(value) = e.components.get(name) else {
                continue;
            };
            let (mesh, node) = if name == INSTANCE_SET {
                let source: InstanceSet =
                    serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
                if !tables.contains_key(&source.table) {
                    let t = InstanceTable::decode(&read(&source.table)?)
                        .map_err(|e| CliError::new("instance_table", e, json!({"entity":id})))?;
                    tables.insert(source.table.clone(), t);
                }
                let table = &tables[&source.table];
                total += table.records.len();
                if total > MAX_INSTANCES
                    || source.visible[0]
                        .checked_add(source.visible[1])
                        .is_none_or(|end| end as usize > table.records.len())
                {
                    return Err(CliError::new(
                        "instance_table",
                        "Visible range exceeds table count or scene exceeds 65536 table instances",
                        json!({"entity":id}),
                    ));
                }
                (source.mesh, source.mesh_node)
            } else {
                let source: InstanceBurst =
                    serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
                (source.mesh, source.mesh_node)
            };
            if !meshes.contains_key(&mesh) {
                let parsed = engine_assets::CharacterAsset::parse(&read(&mesh)?).map_err(|e| {
                    CliError::new(
                        "instance_mesh",
                        "Instance mesh rejected",
                        json!({"diagnostics":e,"entity":id}),
                    )
                })?;
                meshes.insert(mesh.clone(), parsed);
            }
            meshes[&mesh]
                .validate_static_instance_node(node)
                .map_err(|e| {
                    CliError::new(
                        "instance_mesh",
                        e,
                        json!({"entity":id,"asset":mesh,"node":node}),
                    )
                })?;
            if e.components
                .get("engine.material@1")
                .is_some_and(|m| m["alpha_mode"] == "blend")
            {
                return Err(CliError::new(
                    "instance_material",
                    "Explicit populations require opaque/cutout materials",
                    json!({"entity":id}),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> engine_model::Scene {
        serde_json::from_str(include_str!(
            "../../../test-assets/instances/instances.scene.json"
        ))
        .unwrap()
    }
    fn read(id: &str) -> Result<Vec<u8>, CliError> {
        let scene = fixture();
        let source = &scene.entities.values().next().unwrap().components[INSTANCE_SET];
        if source["mesh"] == id {
            Ok(include_bytes!("../../../test-assets/instances/cube.glb").to_vec())
        } else if source["table"] == id {
            Ok(include_bytes!("../../../test-assets/instances/pile.instances").to_vec())
        } else {
            Err(CliError::new(
                "missing_asset",
                "Missing fixture asset",
                json!({"id":id}),
            ))
        }
    }
    #[test]
    fn dormant_table_ranges_and_mesh_nodes_are_admitted() {
        let mut scene = fixture();
        validate(&scene, &read).unwrap();
        let entity = scene.entities.values_mut().next().unwrap();
        entity.components.get_mut(INSTANCE_SET).unwrap()["visible"] = json!([0, 0]);
        entity.components.insert(
            "engine.presentation@1".into(),
            json!({"active":false,"role":"object"}),
        );
        validate(&scene, &read).unwrap();
        scene
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(INSTANCE_SET)
            .unwrap()["mesh_node"] = json!(999);
        assert!(validate(&scene, &read).is_err());
        scene
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(INSTANCE_SET)
            .unwrap()["mesh_node"] = json!(0);
        scene
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(INSTANCE_SET)
            .unwrap()["visible"] = json!([1299, 2]);
        assert!(validate(&scene, &read).is_err());
    }
    #[test]
    fn import_kind_and_malformed_reserved_word() {
        let mut bytes = include_bytes!("../../../test-assets/instances/pile.instances").to_vec();
        assert_eq!(
            crate::asset_format::asset_format(&bytes).unwrap().0,
            "instances"
        );
        assert_eq!(
            crate::asset_format::asset_kind("instances"),
            "instance_table"
        );
        bytes[12] = 1;
        assert!(crate::asset_format::asset_format(&bytes).is_err());
    }
}
