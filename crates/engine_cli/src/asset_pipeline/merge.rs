//! Conservative source updates: merge authored overlays and reject rig identity changes.

use crate::CliError;
use engine_assets::CharacterAsset;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A candidate may be inspected with conflicts, but must not be published with them.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct MergeResult {
    pub value: Value,
    pub conflicts: Vec<MergeConflict>,
}

/// Omitted sides mean an absent object member; explicit JSON null remains present.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct MergeConflict {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incoming: Option<Value>,
}

/// Merge imported source changes without silently replacing authored changes.
///
/// Object members merge independently, but arrays are atomic because their indices
/// are not persistent identities. Conflicting values retain the local side solely
/// for preview; callers must reject publication while `conflicts` is nonempty.
pub(crate) fn merge(base: &Value, local: &Value, incoming: &Value) -> MergeResult {
    let mut conflicts = Vec::new();
    let value = merge_member(Some(base), Some(local), Some(incoming), "", &mut conflicts)
        .expect("The root local and incoming values are present");
    MergeResult { value, conflicts }
}

fn equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => {
            if left == right {
                return true;
            }
            // Reuse engine numeric semantics, including 1 == 1.0 and signed zero.
            // Failed canonicalization must never make two invalid values equal.
            matches!(
                (engine_core::canonical_hash(left), engine_core::canonical_hash(right)),
                (Ok(left), Ok(right)) if left == right
            )
        }
        _ => false,
    }
}

fn merge_member(
    base: Option<&Value>,
    local: Option<&Value>,
    incoming: Option<&Value>,
    path: &str,
    conflicts: &mut Vec<MergeConflict>,
) -> Option<Value> {
    if equal(local, base) {
        return incoming.cloned();
    }
    if equal(incoming, base) || equal(local, incoming) {
        return local.cloned();
    }
    if let (Some(Value::Object(base)), Some(Value::Object(local)), Some(Value::Object(incoming))) =
        (base, local, incoming)
    {
        let keys: BTreeSet<_> = base
            .keys()
            .chain(local.keys())
            .chain(incoming.keys())
            .collect();
        let mut merged = Map::new();
        for key in keys {
            let child_path = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
            if let Some(value) = merge_member(
                base.get(key),
                local.get(key),
                incoming.get(key),
                &child_path,
                conflicts,
            ) {
                merged.insert(key.clone(), value);
            }
        }
        return Some(Value::Object(merged));
    }
    conflicts.push(MergeConflict {
        path: path.into(),
        base: base.cloned(),
        local: local.cloned(),
        incoming: incoming.cloned(),
    });
    local.cloned()
}

/// Verify that an already parsed replacement can retain imported entity bindings.
///
/// Source node indices alone cannot establish identity across exports. Require the
/// complete ordered identity/topology description, including names and active scene
/// membership, to remain unchanged. Node names must be unique and explicitly named;
/// the parser's synthetic `node_{index}` names are not identity evidence.
/// Rest poses, inverse binds, mesh contents,
/// materials and clips may change; the parser and candidate validator still own
/// their validity. A topology change needs a new explicit import/mapping instead.
pub(crate) fn validate_character_compatibility(
    old: &CharacterAsset,
    new: &CharacterAsset,
) -> Result<(), CliError> {
    validate_node_names(old, "old")?;
    validate_node_names(new, "new")?;
    same_identity("/nodes", "node_count", &old.nodes.len(), &new.nodes.len())?;
    same_identity(
        "/scene_roots",
        "scene_roots",
        &old.scene_roots,
        &new.scene_roots,
    )?;
    for (position, (old, new)) in old.nodes.iter().zip(&new.nodes).enumerate() {
        let path = format!("/nodes/{position}");
        same_identity(
            &format!("{path}/index"),
            "node_index",
            &old.index,
            &new.index,
        )?;
        same_identity(&format!("{path}/name"), "node_name", &old.name, &new.name)?;
        same_identity(
            &format!("{path}/parent"),
            "node_parent",
            &old.parent,
            &new.parent,
        )?;
        same_identity(
            &format!("{path}/children"),
            "node_children",
            &old.children,
            &new.children,
        )?;
        same_identity(&format!("{path}/mesh"), "node_mesh", &old.mesh, &new.mesh)?;
        same_identity(&format!("{path}/skin"), "node_skin", &old.skin, &new.skin)?;
        same_identity(
            &format!("{path}/active"),
            "node_active",
            &old.active,
            &new.active,
        )?;
    }
    same_identity("/skins", "skin_count", &old.skins.len(), &new.skins.len())?;
    for (position, (old, new)) in old.skins.iter().zip(&new.skins).enumerate() {
        let path = format!("/skins/{position}");
        same_identity(
            &format!("{path}/index"),
            "skin_index",
            &old.index,
            &new.index,
        )?;
        same_identity(&format!("{path}/name"), "skin_name", &old.name, &new.name)?;
        same_identity(
            &format!("{path}/joints"),
            "skin_joints",
            &old.joints,
            &new.joints,
        )?;
        same_identity(
            &format!("{path}/skeleton"),
            "skin_skeleton",
            &old.skeleton,
            &new.skeleton,
        )?;
    }
    Ok(())
}

fn validate_node_names(asset: &CharacterAsset, source: &str) -> Result<(), CliError> {
    let mut names = BTreeMap::new();
    for (position, node) in asset.nodes.iter().enumerate() {
        let duplicate = names.insert(&node.name, position);
        let synthetic = node.name == format!("node_{}", node.index);
        if node.name.trim().is_empty() || synthetic || duplicate.is_some() {
            return Err(CliError::new(
                "asset_character_topology_changed",
                "Character source nodes need unique explicit names before their authored bindings can be safely reused",
                json!({
                    "diagnostics": [{
                        "code": "ambiguous_node_identity",
                        "path": format!("/nodes/{position}/name"),
                        "message": "Empty, duplicate or source-index-generated names cannot establish stable identity across character exports",
                        "source": source,
                        "name": node.name,
                        "other_node": duplicate,
                        "synthetic": synthetic
                    }]
                }),
            ));
        }
    }
    Ok(())
}

fn same_identity<T: PartialEq + Serialize>(
    path: &str,
    identity: &str,
    old: &T,
    new: &T,
) -> Result<(), CliError> {
    if old == new {
        return Ok(());
    }
    Err(CliError::new(
        "asset_character_topology_changed",
        "Character source identity or topology changed; prepare a new import with an explicit mapping",
        json!({
            "diagnostics": [{
                "code": format!("{identity}_changed"),
                "path": path,
                "message": "The replacement must preserve ordered node and skin identities to reuse authored entity bindings",
                "old": old,
                "new": new
            }]
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_updates_preserve_authored_clips_and_extra_components() {
        let base = json!({
            "components": {
                "engine.rig@1": {"clips": {"walk": {"duration": 60, "tracks": [1, 2]}}},
                "engine.mesh@1": {"asset": "old"}
            }
        });
        let mut local = base.clone();
        local["components"]["engine.rig@1"]["clips"]["pulse"] =
            json!({"duration": 15, "tracks": [7, 8]});
        local["components"]["game.health@1"] = json!({"maximum": 20});
        let mut incoming = base.clone();
        incoming["components"]["engine.rig@1"]["clips"]["walk"]["tracks"] = json!([3, 4]);
        incoming["components"]["engine.mesh@1"]["asset"] = json!("new");

        let result = merge(&base, &local, &incoming);
        assert!(result.conflicts.is_empty());
        let mut expected = local;
        expected["components"]["engine.rig@1"]["clips"]["walk"]["tracks"] = json!([3, 4]);
        expected["components"]["engine.mesh@1"]["asset"] = json!("new");
        assert_eq!(result.value, expected);
    }

    #[test]
    fn identical_updates_and_unchanged_source_keep_local_values() {
        let base = json!({"count": 1, "label": "original"});
        let local = json!({"count": 2, "label": "authored"});
        let incoming = json!({"count": 2, "label": "original"});
        let result = merge(&base, &local, &incoming);
        assert!(result.conflicts.is_empty());
        assert_eq!(result.value, local);
    }

    #[test]
    fn independent_deletions_and_additions_merge() {
        let base = json!({"local_delete": 1, "source_delete": 2, "keep": 3});
        let local = json!({"source_delete": 2, "keep": 3, "local_add": null});
        let incoming = json!({"local_delete": 1, "keep": 4, "source_add": 5});
        let result = merge(&base, &local, &incoming);
        assert!(result.conflicts.is_empty());
        assert_eq!(
            result.value,
            json!({"keep": 4, "local_add": null, "source_add": 5})
        );
    }

    #[test]
    fn deletion_and_null_are_distinct_in_merge_and_conflict_evidence() {
        let result = merge(&json!({"value": 1}), &json!({}), &json!({"value": null}));
        assert_eq!(result.value, json!({}));
        assert_eq!(result.conflicts.len(), 1);
        let conflict = &result.conflicts[0];
        assert_eq!(conflict.path, "/value");
        assert_eq!(conflict.base, Some(json!(1)));
        assert_eq!(conflict.local, None);
        assert_eq!(conflict.incoming, Some(Value::Null));
        let encoded = serde_json::to_value(conflict).unwrap();
        assert!(!encoded.as_object().unwrap().contains_key("local"));
        assert_eq!(encoded.get("incoming"), Some(&Value::Null));

        let result = merge(&json!({"value": 1}), &json!({"value": null}), &json!({}));
        assert_eq!(result.value, json!({"value": null}));
        assert_eq!(result.conflicts[0].local, Some(Value::Null));
        assert_eq!(result.conflicts[0].incoming, None);
    }

    #[test]
    fn overlapping_changes_have_escaped_pointer_and_keep_local_preview() {
        let base = json!({"a/b~c": {"x": 1, "y": 2}});
        let local = json!({"a/b~c": {"x": 3, "y": 2}});
        let incoming = json!({"a/b~c": {"x": 4, "y": 5}});
        let result = merge(&base, &local, &incoming);
        assert_eq!(result.value, json!({"a/b~c": {"x": 3, "y": 5}}));
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].path, "/a~1b~0c/x");
        assert_eq!(result.conflicts[0].base, Some(json!(1)));
        assert_eq!(result.conflicts[0].local, Some(json!(3)));
        assert_eq!(result.conflicts[0].incoming, Some(json!(4)));
    }

    #[test]
    fn arrays_are_atomic_even_when_edits_touch_different_positions() {
        let result = merge(
            &json!({"values": [1, 2]}),
            &json!({"values": [3, 2]}),
            &json!({"values": [1, 4]}),
        );
        assert_eq!(result.value, json!({"values": [3, 2]}));
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].path, "/values");
        assert_eq!(result.conflicts[0].base, Some(json!([1, 2])));
    }

    #[test]
    fn incompatible_types_and_independently_added_objects_conflict() {
        let result = merge(
            &json!({}),
            &json!({"new": {"a": 1}}),
            &json!({"new": {"b": 2}}),
        );
        assert_eq!(result.conflicts[0].path, "/new");
        assert_eq!(result.conflicts[0].base, None);
        assert_eq!(result.value, json!({"new": {"a": 1}}));
        let result = merge(&json!({"a": 1}), &json!([2]), &json!({"a": 3}));
        assert_eq!(result.value, json!([2]));
        assert_eq!(result.conflicts[0].path, "");
    }

    #[test]
    fn numeric_equality_matches_engine_semantics_without_rounding() {
        let result = merge(
            &json!({"a": 1, "z": 0}),
            &json!({"a": 1.0, "z": -0.0}),
            &json!({"a": 2, "z": 3}),
        );
        assert!(result.conflicts.is_empty());
        assert_eq!(result.value, json!({"a": 2, "z": 3}));
        let result = merge(&json!(1.0), &json!(1.0000000000000002), &json!(2.0));
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.value, json!(1.0000000000000002));
        // Rejected wire integers must not compare equal after f64 rounding.
        let result = merge(
            &json!(9_007_199_254_740_992_u64),
            &json!(9_007_199_254_740_993_u64),
            &json!(0),
        );
        assert_eq!(result.conflicts.len(), 1);
    }

    fn character() -> CharacterAsset {
        CharacterAsset::parse(include_bytes!(
            "../../../../test-assets/characters/CesiumMan/CesiumMan.glb"
        ))
        .expect("The licensed character fixture must remain parseable")
    }

    #[test]
    fn character_rest_geometry_material_and_clip_changes_are_compatible() {
        let old = character();
        let mut new = old.clone();
        new.nodes[0].local.translation[0] += 0.25;
        new.nodes[0].world_matrix[3][0] += 0.25;
        new.skins[0].inverse_bind_matrices[0][3][0] += 0.25;
        new.primitives[0].vertices[0].position[0] += 0.25;
        new.primitives[0].material.color = [0.5, 0.3, 0.2];
        new.rest_bounds.max[0] += 0.25;
        new.clips[0].name = "updated_clip".into();
        new.clips[0].tracks[0].samples[0][0] += 0.25;
        validate_character_compatibility(&old, &new).unwrap();
    }

    #[test]
    fn character_ambiguous_names_do_not_establish_identity() {
        let old = character();
        for name in [
            String::new(),
            " ".into(),
            "node_0".into(),
            old.nodes[1].name.clone(),
        ] {
            let mut ambiguous = old.clone();
            ambiguous.nodes[0].name = name;
            for (before, after, source) in [(&old, &ambiguous, "new"), (&ambiguous, &old, "old")] {
                let error = validate_character_compatibility(before, after).unwrap_err();
                assert_eq!(error.code, "asset_character_topology_changed");
                assert_eq!(
                    error.details["diagnostics"][0]["code"],
                    "ambiguous_node_identity"
                );
                assert_eq!(error.details["diagnostics"][0]["source"], source);
            }
        }
    }

    #[test]
    fn character_reorders_hierarchy_and_bindings_fail_with_structured_evidence() {
        let old = character();
        type Mutation = fn(&mut CharacterAsset);
        let mutations: &[(&str, &str, Mutation)] = &[
            ("/nodes", "node_count_changed", |asset| {
                asset.nodes.pop();
            }),
            ("/scene_roots", "scene_roots_changed", |asset| {
                asset.scene_roots.clear();
            }),
            ("/nodes/0/index", "node_index_changed", |asset| {
                asset.nodes.swap(0, 1);
            }),
            ("/nodes/0/name", "node_name_changed", |asset| {
                asset.nodes[0].name.push_str("_renamed");
            }),
            ("/nodes/0/parent", "node_parent_changed", |asset| {
                asset.nodes[0].parent = Some(0);
            }),
            ("/nodes/0/children", "node_children_changed", |asset| {
                asset.nodes[0].children.push(0);
            }),
            ("/nodes/0/mesh", "node_mesh_changed", |asset| {
                asset.nodes[0].mesh = Some(usize::MAX);
            }),
            ("/nodes/0/skin", "node_skin_changed", |asset| {
                asset.nodes[0].skin = Some(usize::MAX);
            }),
            ("/nodes/0/active", "node_active_changed", |asset| {
                asset.nodes[0].active = !asset.nodes[0].active;
            }),
            ("/skins", "skin_count_changed", |asset| {
                asset.skins.pop();
            }),
            ("/skins/0/index", "skin_index_changed", |asset| {
                asset.skins[0].index += 1;
            }),
            ("/skins/0/name", "skin_name_changed", |asset| {
                asset.skins[0].name.push_str("_renamed");
            }),
            ("/skins/0/joints", "skin_joints_changed", |asset| {
                asset.skins[0].joints.swap(0, 1);
            }),
            ("/skins/0/skeleton", "skin_skeleton_changed", |asset| {
                asset.skins[0].skeleton = Some(usize::MAX);
            }),
        ];
        for (path, code, mutate) in mutations {
            let mut new = old.clone();
            mutate(&mut new);
            let error = validate_character_compatibility(&old, &new).unwrap_err();
            assert_eq!(error.code, "asset_character_topology_changed");
            assert_eq!(error.details["diagnostics"][0]["path"], *path);
            assert_eq!(error.details["diagnostics"][0]["code"], *code);
            assert_ne!(
                error.details["diagnostics"][0]["old"],
                error.details["diagnostics"][0]["new"]
            );
        }
    }
}
