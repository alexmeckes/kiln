//! Zero-compile, bounded, symlink-safe scene hierarchy & topology inspector
//! backing `kiln scene-tree`, MCP `engine_scene_tree`, and HTTP `GET /api/scene-tree`.

use crate::{CliError, project::confined_path, store::read_bounded};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub const DEFAULT_MAX_DEPTH: usize = 16;
pub const MAX_DEPTH_LIMIT: usize = 32;
pub const DEFAULT_MAX_NODES: usize = 128;
pub const MAX_NODES_LIMIT: usize = 512;

const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;

struct EntityInfo {
    label: Option<String>,
    tags: Vec<&'static str>,
    component_count: usize,
    dangling_parent: Option<String>,
    cycle_broken: bool,
}

#[derive(Default)]
struct SceneSummary {
    cameras: usize,
    lights: usize,
    scripts: usize,
    colliders: usize,
    ui: usize,
}

/// Inspect a scene's parent-child hierarchy and high-level component topology without compiling.
pub fn build_scene_tree(
    project_root: &Path,
    scene_override: Option<&str>,
    max_depth: usize,
    max_nodes: usize,
) -> Result<Value, CliError> {
    if max_depth == 0 || max_depth > MAX_DEPTH_LIMIT {
        return Err(CliError::new(
            "invalid_scene_tree_options",
            format!("max_depth must be between 1 and {MAX_DEPTH_LIMIT} (got {max_depth})"),
            json!({
                "max_depth": max_depth,
                "min": 1,
                "max": MAX_DEPTH_LIMIT,
            }),
        ));
    }
    if max_nodes == 0 || max_nodes > MAX_NODES_LIMIT {
        return Err(CliError::new(
            "invalid_scene_tree_options",
            format!("max_nodes must be between 1 and {MAX_NODES_LIMIT} (got {max_nodes})"),
            json!({
                "max_nodes": max_nodes,
                "min": 1,
                "max": MAX_NODES_LIMIT,
            }),
        ));
    }

    let root = fs::canonicalize(project_root).map_err(|err| CliError::io(project_root, err))?;
    if !root.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            format!(
                "Project root is not a directory: {}",
                project_root.display()
            ),
            json!({ "project": project_root }),
        ));
    }

    let scene_rel = resolve_target_scene(&root, scene_override)?;
    let candidate = confined_path(&root, &scene_rel, true)?;
    match fs::metadata(&candidate) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(CliError::new(
                "scene_tree_not_found",
                format!("Scene path is not a file: {scene_rel}"),
                json!({ "scene": scene_rel }),
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::new(
                "scene_tree_not_found",
                format!("Scene file not found: {scene_rel}"),
                json!({ "scene": scene_rel }),
            ));
        }
        Err(err) => return Err(CliError::io(&candidate, err)),
    }
    let confined = confined_path(&root, &scene_rel, false)?;
    let bytes = read_bounded(&confined, MAX_SCENE_BYTES)?;
    let scene: Value = serde_json::from_slice(&bytes).map_err(|err| {
        CliError::new(
            "invalid_scene_json",
            err.to_string(),
            json!({ "scene": scene_rel }),
        )
    })?;

    let entities_map = scene
        .get("entities")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CliError::new(
                "invalid_scene_json",
                "Scene JSON must be an object with an 'entities' object",
                json!({ "scene": scene_rel }),
            )
        })?;

    let mut all_ids: Vec<String> = entities_map.keys().cloned().collect();
    all_ids.sort();
    let id_set: BTreeSet<String> = all_ids.iter().cloned().collect();

    let mut info: BTreeMap<String, EntityInfo> = BTreeMap::new();
    let mut parent_of: BTreeMap<String, String> = BTreeMap::new();
    let mut children_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut summary = SceneSummary::default();
    let mut cycles_detected = 0usize;
    let mut dangling_parents = 0usize;

    for id in &all_ids {
        let entity = &entities_map[id];
        let label = entity
            .get("label")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let (tags, component_count) = extract_entity_tags(entity, &mut summary);
        let raw_parent = extract_parent_id(entity);

        let mut dangling_parent = None;
        let mut cycle_broken = false;
        if let Some(parent_id) = raw_parent {
            if parent_id == id.as_str() {
                cycles_detected += 1;
                cycle_broken = true;
            } else if !id_set.contains(&parent_id) {
                dangling_parents += 1;
                dangling_parent = Some(parent_id);
            } else {
                parent_of.insert(id.clone(), parent_id.clone());
                children_of.entry(parent_id).or_default().push(id.clone());
            }
        }

        info.insert(
            id.clone(),
            EntityInfo {
                label,
                tags,
                component_count,
                dangling_parent,
                cycle_broken,
            },
        );
    }

    // Collect initial roots (entities without a valid in-scene parent).
    let mut root_ids: Vec<String> = all_ids
        .iter()
        .filter(|id| !parent_of.contains_key(id.as_str()))
        .cloned()
        .collect();

    // Detect and deterministically break any pure parent cycles (e.g. A -> B -> A).
    let mut reached: BTreeSet<String> = BTreeSet::new();
    let mut max_depth_seen = 0usize;
    for root_id in &root_ids {
        measure_subtree(root_id, 1, &children_of, &mut reached, &mut max_depth_seen);
    }
    for id in &all_ids {
        if reached.contains(id) {
            continue;
        }
        // Walk parent links to find the cycle and break at its lexicographically smallest ID.
        let mut chain_index: BTreeMap<String, usize> = BTreeMap::new();
        let mut chain: Vec<String> = Vec::new();
        let mut cursor = id.clone();
        while !chain_index.contains_key(&cursor) {
            chain_index.insert(cursor.clone(), chain.len());
            chain.push(cursor.clone());
            match parent_of.get(&cursor) {
                Some(next) => cursor = next.clone(),
                None => break,
            }
        }
        let break_node = if let Some(&start_idx) = chain_index.get(&cursor) {
            chain[start_idx..].iter().min().cloned().unwrap_or(cursor)
        } else {
            id.clone()
        };
        if let Some(prev_parent) = parent_of.remove(&break_node)
            && let Some(siblings) = children_of.get_mut(&prev_parent)
        {
            siblings.retain(|child| child != &break_node);
        }
        cycles_detected += 1;
        if let Some(entry) = info.get_mut(&break_node) {
            entry.cycle_broken = true;
        }
        root_ids.push(break_node.clone());
        measure_subtree(
            &break_node,
            1,
            &children_of,
            &mut reached,
            &mut max_depth_seen,
        );
    }
    root_ids.sort();

    let mut emitter = TreeEmitter {
        max_depth,
        max_nodes,
        info: &info,
        children_of: &children_of,
        nodes_emitted: 0,
        truncated: false,
    };
    let mut roots_json = Vec::new();

    for root_id in &root_ids {
        if emitter.nodes_emitted >= emitter.max_nodes {
            emitter.truncated = true;
            break;
        }
        let mut path_guard: BTreeSet<String> = BTreeSet::new();
        if let Some(node) = emitter.emit_node(root_id, 1, &mut path_guard) {
            roots_json.push(node);
        }
    }
    let truncated = emitter.truncated;

    Ok(json!({
        "scene": scene_rel,
        "entity_count": all_ids.len(),
        "root_count": root_ids.len(),
        "max_depth_seen": max_depth_seen,
        "cycles_detected": cycles_detected,
        "dangling_parents": dangling_parents,
        "truncated": truncated,
        "summary": {
            "cameras": summary.cameras,
            "lights": summary.lights,
            "scripts": summary.scripts,
            "colliders": summary.colliders,
            "ui": summary.ui,
        },
        "roots": roots_json,
    }))
}

fn resolve_target_scene(root: &Path, scene_override: Option<&str>) -> Result<String, CliError> {
    if let Some(raw) = scene_override {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_scene_tree_options",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }
    if let Some(entry) = crate::context::read_manifest_entry_scene(root) {
        return Ok(entry);
    }
    let (discovered, _) = crate::context::discover_project_scenes(root, None);
    discovered.into_iter().next().ok_or_else(|| {
        CliError::new(
            "scene_tree_not_found",
            "No entry_scene or discovered scene found in project",
            json!({}),
        )
    })
}

fn extract_parent_id(entity: &Value) -> Option<String> {
    if let Some(parent) = entity
        .get("parent")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(parent.to_owned());
    }
    let comp = entity
        .get("components")
        .and_then(Value::as_object)
        .and_then(|c| c.get("engine.parent@1"))?;
    comp.as_str()
        .or_else(|| comp.get("parent").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn extract_entity_tags(entity: &Value, summary: &mut SceneSummary) -> (Vec<&'static str>, usize) {
    let Some(comps) = entity.get("components").and_then(Value::as_object) else {
        return (Vec::new(), 0);
    };
    let mut tags: BTreeSet<&'static str> = BTreeSet::new();
    for key in comps.keys() {
        let lower = key.to_ascii_lowercase();
        if lower.contains("camera") {
            tags.insert("camera");
        }
        if lower.contains("light") {
            tags.insert("light");
        }
        if lower == "engine.script@1" || lower.contains(".script@") {
            tags.insert("script");
        }
        if lower.contains("collider") {
            tags.insert("collider");
        }
        if lower.contains("rigid_body") {
            tags.insert("rigid_body");
        }
        if lower.contains(".ui@") || lower.contains(".ui_") {
            tags.insert("ui");
        }
        if lower.contains(".mesh@") || lower.contains(".shape@") || lower.contains(".terrain@") {
            tags.insert("mesh");
        }
        if lower.contains("sprite") || lower.contains("tile") {
            tags.insert("sprite");
        }
        if lower.contains("audio") {
            tags.insert("audio");
        }
        if lower.contains("particle") || lower.contains("trail") {
            tags.insert("particle");
        }
        if lower.contains("joint") || lower.contains(".rig@") || lower.contains(".skin@") {
            tags.insert("joint");
        }
        if lower.contains("prefab") {
            tags.insert("prefab");
        }
    }
    if tags.contains("camera") {
        summary.cameras += 1;
    }
    if tags.contains("light") {
        summary.lights += 1;
    }
    if tags.contains("script") {
        summary.scripts += 1;
    }
    if tags.contains("collider") {
        summary.colliders += 1;
    }
    if tags.contains("ui") {
        summary.ui += 1;
    }
    (tags.into_iter().collect(), comps.len())
}

fn measure_subtree(
    id: &str,
    depth: usize,
    children_of: &BTreeMap<String, Vec<String>>,
    reached: &mut BTreeSet<String>,
    max_depth_seen: &mut usize,
) {
    if !reached.insert(id.to_owned()) {
        return;
    }
    if depth > *max_depth_seen {
        *max_depth_seen = depth;
    }
    if let Some(children) = children_of.get(id) {
        for child in children {
            measure_subtree(child, depth + 1, children_of, reached, max_depth_seen);
        }
    }
}

struct TreeEmitter<'a> {
    max_depth: usize,
    max_nodes: usize,
    info: &'a BTreeMap<String, EntityInfo>,
    children_of: &'a BTreeMap<String, Vec<String>>,
    nodes_emitted: usize,
    truncated: bool,
}

impl TreeEmitter<'_> {
    fn emit_node(
        &mut self,
        id: &str,
        depth: usize,
        path_guard: &mut BTreeSet<String>,
    ) -> Option<Value> {
        if self.nodes_emitted >= self.max_nodes {
            self.truncated = true;
            return None;
        }
        if !path_guard.insert(id.to_owned()) {
            return None;
        }
        self.nodes_emitted += 1;

        let entity_info = self.info.get(id)?;
        let mut children_json = Vec::new();
        if let Some(children) = self.children_of.get(id)
            && !children.is_empty()
        {
            if depth >= self.max_depth {
                self.truncated = true;
            } else {
                for child in children {
                    if self.nodes_emitted >= self.max_nodes {
                        self.truncated = true;
                        break;
                    }
                    if let Some(child_node) = self.emit_node(child, depth + 1, path_guard) {
                        children_json.push(child_node);
                    }
                }
            }
        }
        path_guard.remove(id);

        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("label".into(), json!(entity_info.label));
        obj.insert("tags".into(), json!(entity_info.tags));
        obj.insert("component_count".into(), json!(entity_info.component_count));
        if let Some(dangling) = &entity_info.dangling_parent {
            obj.insert("dangling_parent".into(), json!(dangling));
        }
        if entity_info.cycle_broken {
            obj.insert("cycle_broken".into(), json!(true));
        }
        obj.insert("children".into(), Value::Array(children_json));
        Some(Value::Object(obj))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_tree_builds_nested_hierarchy_breaks_cycles_handles_dangling_and_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"TreeFixture\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": {
                        "label": "RigRoot",
                        "parent": null,
                        "components": { "engine.rig@1": {}, "engine.transform3d@1": {} }
                    },
                    "e2": {
                        "label": "Torso",
                        "parent": "e1",
                        "components": { "engine.joint@1": {}, "engine.collider@1": {} }
                    },
                    "e3": {
                        "label": "HeadCam",
                        "parent": "e2",
                        "components": { "engine.follow_camera@1": {}, "engine.script@1": { "source": "tick();" } }
                    },
                    "e4": {
                        "label": "OrphanLight",
                        "parent": "missing-parent",
                        "components": { "engine.light@1": {} }
                    },
                    "e5": {
                        "label": "CycleA",
                        "parent": "e6",
                        "components": { "engine.ui@1": {} }
                    },
                    "e6": {
                        "label": "CycleB",
                        "parent": "e5",
                        "components": { "engine.mesh@1": {} }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let tree = build_scene_tree(root, None, DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES).unwrap();
        assert_eq!(tree["scene"], "scenes/main.scene.json");
        assert_eq!(tree["entity_count"], 6);
        assert_eq!(tree["root_count"], 3); // e1, e4 (dangling), e5 (broken cycle)
        assert_eq!(tree["max_depth_seen"], 3);
        assert_eq!(tree["cycles_detected"], 1);
        assert_eq!(tree["dangling_parents"], 1);
        assert_eq!(tree["truncated"], false);
        assert_eq!(tree["summary"]["cameras"], 1);
        assert_eq!(tree["summary"]["lights"], 1);
        assert_eq!(tree["summary"]["scripts"], 1);
        assert_eq!(tree["summary"]["colliders"], 1);
        assert_eq!(tree["summary"]["ui"], 1);

        let roots = tree["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 3);
        assert_eq!(roots[0]["id"], "e1");
        assert_eq!(roots[0]["children"][0]["id"], "e2");
        assert_eq!(roots[0]["children"][0]["children"][0]["id"], "e3");
        assert_eq!(roots[1]["id"], "e4");
        assert_eq!(roots[1]["dangling_parent"], "missing-parent");
        assert_eq!(roots[2]["id"], "e5");
        assert_eq!(roots[2]["cycle_broken"], true);
        assert_eq!(roots[2]["children"][0]["id"], "e6");

        // max_depth = 1 truncates nested children.
        let shallow = build_scene_tree(root, None, 1, DEFAULT_MAX_NODES).unwrap();
        assert_eq!(shallow["truncated"], true);
        assert_eq!(shallow["roots"][0]["children"], json!([]));

        // max_nodes = 2 truncates emitted nodes.
        let capped = build_scene_tree(root, None, DEFAULT_MAX_DEPTH, 2).unwrap();
        assert_eq!(capped["truncated"], true);
        assert_eq!(capped["roots"].as_array().unwrap().len(), 1);
        assert_eq!(capped["roots"][0]["children"].as_array().unwrap().len(), 1);
        assert_eq!(capped["roots"][0]["children"][0]["children"], json!([]));

        // Validation & confinement rejections.
        assert_eq!(
            build_scene_tree(root, None, 0, 10).unwrap_err().code,
            "invalid_scene_tree_options"
        );
        assert_eq!(
            build_scene_tree(root, None, MAX_DEPTH_LIMIT + 1, 10)
                .unwrap_err()
                .code,
            "invalid_scene_tree_options"
        );
        assert_eq!(
            build_scene_tree(root, None, 10, 0).unwrap_err().code,
            "invalid_scene_tree_options"
        );
        assert_eq!(
            build_scene_tree(root, None, 10, MAX_NODES_LIMIT + 1)
                .unwrap_err()
                .code,
            "invalid_scene_tree_options"
        );
        assert_eq!(
            build_scene_tree(root, Some("../outside.scene.json"), 10, 10)
                .unwrap_err()
                .code,
            "path_outside_project"
        );
        assert_eq!(
            build_scene_tree(root, Some("scenes/missing.scene.json"), 10, 10)
                .unwrap_err()
                .code,
            "scene_tree_not_found"
        );
    }

    #[test]
    fn scene_tree_inspects_real_workspace_examples() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

        let action_hub = build_scene_tree(
            &workspace_root.join("examples/action-game"),
            Some("scenes/hub.scene.json"),
            DEFAULT_MAX_DEPTH,
            DEFAULT_MAX_NODES,
        )
        .unwrap();
        assert_eq!(action_hub["scene"], "scenes/hub.scene.json");
        assert_eq!(action_hub["entity_count"], 62);
        assert_eq!(action_hub["cycles_detected"], 0);
        assert_eq!(action_hub["dangling_parents"], 0);
        assert!(action_hub["max_depth_seen"].as_u64().unwrap() >= 3);
        assert!(action_hub["summary"]["cameras"].as_u64().unwrap() >= 1);

        let citadel = build_scene_tree(
            &workspace_root.join("examples/sky-citadel"),
            None,
            DEFAULT_MAX_DEPTH,
            DEFAULT_MAX_NODES,
        )
        .unwrap();
        assert_eq!(citadel["scene"], "scenes/citadel.scene.json");
        assert_eq!(citadel["entity_count"], 14);
        assert_eq!(citadel["cycles_detected"], 0);
        assert_eq!(citadel["dangling_parents"], 0);
        assert!(citadel["summary"]["scripts"].as_u64().unwrap() >= 1);
    }
}
