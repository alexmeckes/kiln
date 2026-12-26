//! Semantic entity/component/pointer auto-rebase engine for collaborative authoring.
//!
//! When two humans or their agents edit a shared scene concurrently from slightly
//! behind `current_revision`, disjoint entity, component, metadata, and RFC 6901
//! JSON pointer edits can be rebased cleanly onto the latest scene revision without
//! dropping or corrupting committed work.

use crate::store::{ApplyRequest, AuthoringOperation, ChildrenPolicy, Receipt, SceneStore};
use crate::{CliError, serialization_error};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Which entity-level metadata field an operation mutates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityMetaField {
    Label,
    Parent,
}

/// Structured footprint of a single `AuthoringOperation` used for semantic
/// conflict detection during auto-rebase.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpFootprint {
    WholeScene,
    EntityCreate {
        entity_id: String,
    },
    EntityDelete {
        entity_id: String,
    },
    EntityMeta {
        entity_id: String,
        field: EntityMetaField,
    },
    ComponentWhole {
        entity_id: String,
        component: String,
    },
    ComponentPointer {
        entity_id: String,
        component: String,
        pointer: String,
    },
}

/// Describes a single semantic conflict between an incoming operation and a
/// previously committed operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictDetail {
    pub entity_id: Option<String>,
    pub component: Option<String>,
    pub pointer: Option<String>,
    pub reason: String,
}

/// A committed scene transaction in the recent collaborative history window.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommittedOpRecord {
    pub seq: u64,
    pub actor_id: String,
    pub before_revision: String,
    pub after_revision: String,
    pub operations: Vec<AuthoringOperation>,
}

/// Outcome of applying an `ApplyRequest` through `apply_with_rebase`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RebaseApplyOutcome {
    pub receipt: Receipt,
    pub rebased: bool,
    pub rebased_from: Option<String>,
    pub rebased_over_commits: usize,
}

/// Classify every `AuthoringOperation` into its semantic `OpFootprint`.
pub fn extract_footprints(ops: &[AuthoringOperation]) -> Vec<OpFootprint> {
    ops.iter()
        .map(|op| match op {
            AuthoringOperation::SceneReplace { .. } => OpFootprint::WholeScene,
            AuthoringOperation::EntityCreate { entity_id, .. } => OpFootprint::EntityCreate {
                entity_id: entity_id.clone(),
            },
            AuthoringOperation::EntityDelete { entity_id, .. } => OpFootprint::EntityDelete {
                entity_id: entity_id.clone(),
            },
            AuthoringOperation::EntityRename { entity_id, .. } => OpFootprint::EntityMeta {
                entity_id: entity_id.clone(),
                field: EntityMetaField::Label,
            },
            AuthoringOperation::EntityReparent { entity_id, .. } => OpFootprint::EntityMeta {
                entity_id: entity_id.clone(),
                field: EntityMetaField::Parent,
            },
            AuthoringOperation::ComponentAdd {
                entity_id,
                component,
                ..
            }
            | AuthoringOperation::ComponentRemove {
                entity_id,
                component,
                ..
            } => OpFootprint::ComponentWhole {
                entity_id: entity_id.clone(),
                component: component.clone(),
            },
            AuthoringOperation::ComponentSet {
                entity_id,
                component,
                pointer,
                ..
            } => OpFootprint::ComponentPointer {
                entity_id: entity_id.clone(),
                component: component.clone(),
                pointer: pointer.clone(),
            },
        })
        .collect()
}

/// Returns `true` when two RFC 6901 JSON pointers overlap (are equal, either is
/// the root `""`, or one is a `/`-delimited segment prefix of the other).
///
/// For example, `/foo` and `/foobar` are disjoint (`false`), `/a` and `/a/b`
/// overlap (`true`), and `""` overlaps every pointer (`true`). Malformed
/// non-empty pointers that lack a leading `/` are treated conservatively as
/// overlapping.
pub fn pointers_overlap(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() || a == b {
        return true;
    }
    if !a.starts_with('/') || !b.starts_with('/') {
        return true;
    }
    let is_segment_prefix = |parent: &str, child: &str| {
        child
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    is_segment_prefix(a, b) || is_segment_prefix(b, a)
}

fn footprint_entity_id(footprint: &OpFootprint) -> Option<&str> {
    match footprint {
        OpFootprint::WholeScene => None,
        OpFootprint::EntityCreate { entity_id }
        | OpFootprint::EntityDelete { entity_id }
        | OpFootprint::EntityMeta { entity_id, .. }
        | OpFootprint::ComponentWhole { entity_id, .. }
        | OpFootprint::ComponentPointer { entity_id, .. } => Some(entity_id.as_str()),
    }
}

fn compare_footprints(incoming: &OpFootprint, committed: &OpFootprint) -> Option<ConflictDetail> {
    if matches!(incoming, OpFootprint::WholeScene) || matches!(committed, OpFootprint::WholeScene) {
        return Some(ConflictDetail {
            entity_id: None,
            component: None,
            pointer: None,
            reason: "whole_scene_replace".into(),
        });
    }

    let inc_entity = footprint_entity_id(incoming)?;
    let com_entity = footprint_entity_id(committed)?;
    if inc_entity != com_entity {
        return None;
    }

    match (incoming, committed) {
        (OpFootprint::EntityDelete { .. }, _) | (_, OpFootprint::EntityDelete { .. }) => {
            Some(ConflictDetail {
                entity_id: Some(inc_entity.to_owned()),
                component: None,
                pointer: None,
                reason: "entity_delete_conflict".into(),
            })
        }
        (OpFootprint::EntityCreate { .. }, _) | (_, OpFootprint::EntityCreate { .. }) => {
            Some(ConflictDetail {
                entity_id: Some(inc_entity.to_owned()),
                component: None,
                pointer: None,
                reason: "entity_create_conflict".into(),
            })
        }
        (
            OpFootprint::EntityMeta { field: inc_f, .. },
            OpFootprint::EntityMeta { field: com_f, .. },
        ) => {
            if inc_f == com_f {
                let reason = match inc_f {
                    EntityMetaField::Label => "entity_label_conflict",
                    EntityMetaField::Parent => "entity_parent_conflict",
                };
                Some(ConflictDetail {
                    entity_id: Some(inc_entity.to_owned()),
                    component: None,
                    pointer: None,
                    reason: reason.into(),
                })
            } else {
                None
            }
        }
        (OpFootprint::EntityMeta { .. }, _) | (_, OpFootprint::EntityMeta { .. }) => None,
        (
            OpFootprint::ComponentWhole {
                component: inc_c, ..
            },
            OpFootprint::ComponentWhole {
                component: com_c, ..
            },
        ) => (inc_c == com_c).then(|| ConflictDetail {
            entity_id: Some(inc_entity.to_owned()),
            component: Some(inc_c.clone()),
            pointer: None,
            reason: "component_conflict".into(),
        }),
        (
            OpFootprint::ComponentWhole {
                component: inc_c, ..
            },
            OpFootprint::ComponentPointer {
                component: com_c,
                pointer,
                ..
            },
        )
        | (
            OpFootprint::ComponentPointer {
                component: inc_c,
                pointer,
                ..
            },
            OpFootprint::ComponentWhole {
                component: com_c, ..
            },
        ) => (inc_c == com_c).then(|| ConflictDetail {
            entity_id: Some(inc_entity.to_owned()),
            component: Some(inc_c.clone()),
            pointer: Some(pointer.clone()),
            reason: "component_and_pointer_conflict".into(),
        }),
        (
            OpFootprint::ComponentPointer {
                component: inc_c,
                pointer: inc_p,
                ..
            },
            OpFootprint::ComponentPointer {
                component: com_c,
                pointer: com_p,
                ..
            },
        ) => (inc_c == com_c && pointers_overlap(inc_p, com_p)).then(|| ConflictDetail {
            entity_id: Some(inc_entity.to_owned()),
            component: Some(inc_c.clone()),
            pointer: Some(inc_p.clone()),
            reason: "pointer_overlap".into(),
        }),
        (OpFootprint::WholeScene, _) | (_, OpFootprint::WholeScene) => unreachable!(),
    }
}

/// Detect all semantic conflicts between `incoming` operations and `committed` operations.
pub fn find_footprint_conflicts(
    incoming: &[AuthoringOperation],
    committed: &[AuthoringOperation],
) -> Vec<ConflictDetail> {
    let incoming_fps = extract_footprints(incoming);
    let committed_fps = extract_footprints(committed);
    let mut conflicts = Vec::new();
    for inc in &incoming_fps {
        for com in &committed_fps {
            if let Some(detail) = compare_footprints(inc, com)
                && !conflicts.contains(&detail)
            {
                conflicts.push(detail);
            }
        }
    }
    conflicts
}

/// Entity ID to parent ID, the only scene state that decides what a cascade removes.
type ParentMap = BTreeMap<String, Option<String>>;

/// `root` plus all of its transitive children.
fn subtree(parents: &ParentMap, root: &str) -> BTreeSet<String> {
    let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, parent) in parents {
        if let Some(parent) = parent {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut found = BTreeSet::from([root.to_owned()]);
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        for child in children.get(id).into_iter().flatten() {
            if found.insert((*child).to_owned()) {
                pending.push(child);
            }
        }
    }
    found
}

/// Apply the hierarchy effect of `op`, returning every entity it deletes.
fn replay_hierarchy(parents: &mut ParentMap, op: &AuthoringOperation) -> BTreeSet<String> {
    match op {
        AuthoringOperation::EntityCreate {
            entity_id, entity, ..
        } => {
            parents.insert(entity_id.clone(), entity.parent.clone());
        }
        AuthoringOperation::EntityReparent {
            entity_id, value, ..
        } => {
            parents.insert(entity_id.clone(), value.as_str().map(str::to_owned));
        }
        AuthoringOperation::EntityDelete { entity_id, .. } => {
            let deleted = subtree(parents, entity_id);
            parents.retain(|id, _| !deleted.contains(id));
            return deleted;
        }
        _ => {}
    }
    BTreeSet::new()
}

/// Reverse the hierarchy effect of a committed `op`. Descendants removed by a
/// committed cascade are not recorded in history and stay absent.
fn undo_hierarchy(parents: &mut ParentMap, op: &AuthoringOperation) {
    match op {
        AuthoringOperation::EntityCreate { entity_id, .. } => {
            parents.remove(entity_id);
        }
        AuthoringOperation::EntityReparent {
            entity_id,
            expected,
            ..
        } => {
            parents.insert(entity_id.clone(), expected.as_str().map(str::to_owned));
        }
        AuthoringOperation::EntityDelete {
            entity_id,
            expected,
            ..
        } => {
            let parent = expected.get("parent").and_then(Value::as_str);
            parents.insert(entity_id.clone(), parent.map(str::to_owned));
        }
        _ => {}
    }
}

/// Every surviving entity that a cascade delete in `incoming` would remove now,
/// or would have removed at the base revision its author saw. Earlier operations
/// in the same request are replayed so each cascade sees the right hierarchy.
fn cascade_delete_scope(
    incoming: &[AuthoringOperation],
    chain: &[&CommittedOpRecord],
    mut current: ParentMap,
) -> BTreeSet<String> {
    let mut base = current.clone();
    for op in chain.iter().rev().flat_map(|r| r.operations.iter().rev()) {
        undo_hierarchy(&mut base, op);
    }
    let mut scope = BTreeSet::new();
    for op in incoming {
        let seen = replay_hierarchy(&mut base, op);
        let removed = replay_hierarchy(&mut current, op);
        if let AuthoringOperation::EntityDelete {
            children: ChildrenPolicy::Cascade,
            ..
        } = op
        {
            scope.extend(seen.into_iter().filter(|id| current.contains_key(id)));
            scope.extend(removed);
        }
    }
    scope
}

/// Resolve the contiguous chain of committed records transitioning from
/// `base_rev` to `current_rev`, walking backwards from the head of `history`.
fn resolve_intervening_chain<'a>(
    history: &'a [CommittedOpRecord],
    base_rev: &str,
    current_rev: &str,
) -> Option<Vec<&'a CommittedOpRecord>> {
    let mut chain = Vec::new();
    let mut cursor = current_rev;
    for record in history.iter().rev() {
        if record.after_revision != cursor {
            return None;
        }
        chain.push(record);
        cursor = record.before_revision.as_str();
        if cursor == base_rev {
            chain.reverse();
            return Some(chain);
        }
    }
    None
}

/// Apply an `ApplyRequest` against `store`, automatically rebasing over recent
/// non-conflicting commits in `history` when the request's base revision is
/// slightly behind the scene's current revision.
pub fn apply_with_rebase(
    store: &mut SceneStore,
    request: &ApplyRequest,
    history: &[CommittedOpRecord],
) -> Result<RebaseApplyOutcome, CliError> {
    if request.params.dry_run {
        return Err(CliError::new(
            "unsupported_request",
            "apply_with_rebase does not support dry_run requests",
            json!({ "dry_run": true }),
        ));
    }

    let loaded = store.read_scene_bytes()?;
    let doc_id = loaded.document_id;
    let current_rev = loaded.document_revision;

    if request.params.documents.len() != 1 || !request.params.documents.contains_key(&doc_id) {
        return Err(CliError::new(
            "document_scope",
            "This CLI requires exactly one document guard for the selected scene ID",
            json!({ "document_id": doc_id }),
        ));
    }

    let base_rev = request.params.documents[&doc_id].clone();

    // Fast path: request is already based on the current scene revision.
    if base_rev == current_rev {
        let value = store.apply(request.clone())?;
        let receipt: Receipt = serde_json::from_value(value).map_err(serialization_error)?;
        return Ok(RebaseApplyOutcome {
            receipt,
            rebased: false,
            rebased_from: None,
            rebased_over_commits: 0,
        });
    }

    // Rebase path: resolve contiguous chain of committed edits from base_rev -> current_rev.
    let Some(chain) = resolve_intervening_chain(history, &base_rev, &current_rev) else {
        return Err(CliError::new(
            "collab_conflict",
            "Base revision is outside the rebase history window",
            json!({
                "reason": "history_window_exceeded",
                "base_revision": base_rev,
                "current_revision": current_rev,
                "retry_hint": "Fetch latest snapshot and retry",
            }),
        ));
    };

    let has_cascade = request.params.operations.iter().any(|op| {
        matches!(
            op,
            AuthoringOperation::EntityDelete {
                children: ChildrenPolicy::Cascade,
                ..
            }
        )
    });
    let cascade_scope = if has_cascade {
        let parents = loaded
            .model
            .entities
            .into_iter()
            .map(|(id, entity)| (id, entity.parent))
            .collect();
        cascade_delete_scope(&request.params.operations, &chain, parents)
    } else {
        BTreeSet::new()
    };

    let mut conflicts = Vec::new();
    let mut conflicting_actors: Vec<String> = Vec::new();
    for record in &chain {
        let mut record_conflicts =
            find_footprint_conflicts(&request.params.operations, &record.operations);
        for footprint in extract_footprints(&record.operations) {
            if let Some(id) = footprint_entity_id(&footprint)
                && cascade_scope.contains(id)
            {
                record_conflicts.push(ConflictDetail {
                    entity_id: Some(id.to_owned()),
                    component: None,
                    pointer: None,
                    reason: "entity_delete_conflict".into(),
                });
            }
        }
        if !record_conflicts.is_empty() {
            if !conflicting_actors.contains(&record.actor_id) {
                conflicting_actors.push(record.actor_id.clone());
            }
            for detail in record_conflicts {
                if !conflicts.contains(&detail) {
                    conflicts.push(detail);
                }
            }
        }
    }

    if !conflicts.is_empty() {
        return Err(CliError::new(
            "collab_conflict",
            "Incoming operations conflict with committed edits",
            json!({
                "reason": "overlapping_edits",
                "base_revision": base_rev,
                "current_revision": current_rev,
                "conflicting_actors": conflicting_actors,
                "conflicts": conflicts,
                "retry_hint": "Inspect conflicting entities at current_revision and retry",
            }),
        ));
    }

    let mut rebased_req = request.clone();
    rebased_req
        .params
        .documents
        .insert(doc_id, current_rev.clone());

    let value = store.apply(rebased_req).map_err(|mut error| {
        if let Some(details) = error.details.as_object_mut() {
            details.insert("rebased_from".into(), json!(base_rev));
            details.insert("rebased_to".into(), json!(current_rev));
        }
        error
    })?;
    let receipt: Receipt = serde_json::from_value(value).map_err(serialization_error)?;

    Ok(RebaseApplyOutcome {
        receipt,
        rebased: true,
        rebased_from: Some(base_rev),
        rebased_over_commits: chain.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ApplyParams;
    use std::fs;
    use std::path::PathBuf;

    const DOC_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const HERO_ID: &str = "11111111-1111-4111-8111-111111111111";
    const ENEMY_ID: &str = "22222222-2222-4222-8222-222222222222";
    const PROP_ID: &str = "33333333-3333-4333-8333-333333333333";

    fn sample_entity(label: &str, x: f64) -> Value {
        json!({
            "label": label,
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [x, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0]
                }
            }
        })
    }

    fn setup_scene() -> (tempfile::TempDir, PathBuf, SceneStore, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("collab.scene.json");
        let scene = json!({
            "schema_version": 1,
            "id": DOC_ID,
            "label": "Collab Scene",
            "entities": {
                HERO_ID: sample_entity("Hero", 0.0),
                ENEMY_ID: sample_entity("Enemy", 5.0),
            }
        });
        fs::write(&path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let store = SceneStore::open(&path).unwrap();
        let rev = store.read_scene_bytes().unwrap().document_revision;
        (dir, path, store, rev)
    }

    fn make_req(req_id: &str, base_rev: &str, ops: Vec<AuthoringOperation>) -> ApplyRequest {
        ApplyRequest {
            protocol_version: "1.0".into(),
            request_id: req_id.into(),
            method: "project.apply".into(),
            params: ApplyParams {
                documents: BTreeMap::from([(DOC_ID.to_owned(), base_rev.to_owned())]),
                validation_catalog: None,
                operations: ops,
                dry_run: false,
            },
        }
    }

    fn commit_direct(
        store: &mut SceneStore,
        seq: u64,
        actor: &str,
        req_id: &str,
        ops: Vec<AuthoringOperation>,
    ) -> CommittedOpRecord {
        let before = store.read_scene_bytes().unwrap().document_revision;
        let req = make_req(req_id, &before, ops.clone());
        let outcome = apply_with_rebase(store, &req, &[]).unwrap();
        assert!(!outcome.rebased);
        CommittedOpRecord {
            seq,
            actor_id: actor.into(),
            before_revision: outcome.receipt.before_revision,
            after_revision: outcome.receipt.after_revision,
            operations: ops,
        }
    }

    #[test]
    fn extract_footprints_classifies_all_operation_variants() {
        let entity: engine_model::EntityDef =
            serde_json::from_value(sample_entity("New", 1.0)).expect("valid EntityDef fixture");
        let ops = vec![
            AuthoringOperation::SceneReplace {
                document_id: DOC_ID.into(),
                value: json!({"schema_version": 1, "id": DOC_ID, "label": "X", "entities": {}}),
            },
            AuthoringOperation::EntityCreate {
                document_id: DOC_ID.into(),
                entity_id: PROP_ID.into(),
                entity,
            },
            AuthoringOperation::EntityDelete {
                document_id: DOC_ID.into(),
                entity_id: PROP_ID.into(),
                expected: json!({}),
                children: ChildrenPolicy::Reject,
            },
            AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: "Hero".into(),
                value: "Player".into(),
            },
            AuthoringOperation::EntityReparent {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: Value::Null,
                value: json!(ENEMY_ID),
            },
            AuthoringOperation::ComponentAdd {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.tags@1".into(),
                value: json!({"tags": ["hero"]}),
            },
            AuthoringOperation::ComponentRemove {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.tags@1".into(),
                expected: json!({"tags": ["hero"]}),
            },
            AuthoringOperation::ComponentSet {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation/0".into(),
                expected: json!(0.0),
                value: json!(2.0),
            },
        ];

        assert_eq!(
            extract_footprints(&ops),
            vec![
                OpFootprint::WholeScene,
                OpFootprint::EntityCreate {
                    entity_id: PROP_ID.into()
                },
                OpFootprint::EntityDelete {
                    entity_id: PROP_ID.into()
                },
                OpFootprint::EntityMeta {
                    entity_id: HERO_ID.into(),
                    field: EntityMetaField::Label,
                },
                OpFootprint::EntityMeta {
                    entity_id: HERO_ID.into(),
                    field: EntityMetaField::Parent,
                },
                OpFootprint::ComponentWhole {
                    entity_id: HERO_ID.into(),
                    component: "engine.tags@1".into(),
                },
                OpFootprint::ComponentWhole {
                    entity_id: HERO_ID.into(),
                    component: "engine.tags@1".into(),
                },
                OpFootprint::ComponentPointer {
                    entity_id: HERO_ID.into(),
                    component: "engine.transform3d@1".into(),
                    pointer: "/translation/0".into(),
                },
            ]
        );
    }

    #[test]
    fn pointers_overlap_handles_rfc6901_boundaries() {
        // Disjoint sibling prefixes that share a string prefix without '/' boundary
        assert!(!pointers_overlap("/foo", "/foobar"));
        assert!(!pointers_overlap("/foobar", "/foo"));
        assert!(!pointers_overlap("/translation/0", "/translation/1"));
        assert!(!pointers_overlap("/", "/a"));
        assert!(!pointers_overlap("/a", "/"));
        assert!(!pointers_overlap("/a~1b", "/a"));
        assert!(!pointers_overlap("/a", "/a~1b"));

        // Overlapping equality, root "", ancestor/descendant, and escaped segment children
        assert!(pointers_overlap("/a", "/a"));
        assert!(pointers_overlap("/a", "/a/b"));
        assert!(pointers_overlap("/a/b", "/a"));
        assert!(pointers_overlap("/translation", "/translation/0"));
        assert!(pointers_overlap("", "/a"));
        assert!(pointers_overlap("/a", ""));
        assert!(pointers_overlap("", ""));
        assert!(pointers_overlap("/", "//a"));
        assert!(pointers_overlap("//a", "/"));
        assert!(pointers_overlap("/a~1b", "/a~1b/c"));
        // Malformed pointer treated conservatively
        assert!(pointers_overlap("foo", "/bar"));
    }

    #[test]
    fn find_footprint_conflicts_respects_semantic_isolation_rules() {
        let rename_hero = AuthoringOperation::EntityRename {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            expected: "Hero".into(),
            value: "Player".into(),
        };
        let reparent_hero = AuthoringOperation::EntityReparent {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            expected: Value::Null,
            value: json!(ENEMY_ID),
        };
        let set_foo = AuthoringOperation::ComponentSet {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "game.stats@1".into(),
            pointer: "/foo".into(),
            expected: json!(1),
            value: json!(2),
        };
        let set_foobar = AuthoringOperation::ComponentSet {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "game.stats@1".into(),
            pointer: "/foobar".into(),
            expected: json!(1),
            value: json!(3),
        };
        let set_foo_child = AuthoringOperation::ComponentSet {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "game.stats@1".into(),
            pointer: "/foo/nested".into(),
            expected: json!(1),
            value: json!(4),
        };
        let set_root = AuthoringOperation::ComponentSet {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "game.stats@1".into(),
            pointer: "".into(),
            expected: json!({}),
            value: json!({}),
        };
        let other_comp = AuthoringOperation::ComponentAdd {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "engine.tags@1".into(),
            value: json!({}),
        };
        let remove_stats = AuthoringOperation::ComponentRemove {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "game.stats@1".into(),
            expected: json!({}),
        };
        let delete_enemy = AuthoringOperation::EntityDelete {
            document_id: DOC_ID.into(),
            entity_id: ENEMY_ID.into(),
            expected: json!({}),
            children: ChildrenPolicy::Reject,
        };
        let delete_hero = AuthoringOperation::EntityDelete {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            expected: json!({}),
            children: ChildrenPolicy::Reject,
        };

        // Disjoint entities never conflict.
        assert!(
            find_footprint_conflicts(std::slice::from_ref(&set_foo), &[delete_enemy]).is_empty()
        );
        // Same entity, disjoint components never conflict.
        assert!(
            find_footprint_conflicts(
                std::slice::from_ref(&set_foo),
                std::slice::from_ref(&other_comp),
            )
            .is_empty()
        );
        // Same entity & component, disjoint pointers (/foo vs /foobar) never conflict.
        assert!(find_footprint_conflicts(std::slice::from_ref(&set_foo), &[set_foobar]).is_empty());
        // Rename + Reparent + Component edits on same entity do NOT conflict.
        assert!(
            find_footprint_conflicts(
                std::slice::from_ref(&rename_hero),
                &[reparent_hero.clone(), set_foo.clone(), other_comp],
            )
            .is_empty()
        );
        assert!(
            find_footprint_conflicts(
                std::slice::from_ref(&reparent_hero),
                std::slice::from_ref(&set_foo),
            )
            .is_empty()
        );

        // Overlapping pointers conflict.
        let c1 = find_footprint_conflicts(std::slice::from_ref(&set_foo), &[set_foo_child]);
        assert_eq!(c1.len(), 1);
        assert_eq!(c1[0].reason, "pointer_overlap");
        assert_eq!(c1[0].entity_id.as_deref(), Some(HERO_ID));
        assert_eq!(c1[0].component.as_deref(), Some("game.stats@1"));

        // Empty root pointer overlaps every pointer on same component.
        let c2 = find_footprint_conflicts(&[set_root], std::slice::from_ref(&set_foo));
        assert_eq!(c2.len(), 1);
        assert_eq!(c2[0].reason, "pointer_overlap");

        // ComponentWhole vs ComponentPointer on same component conflicts.
        let c3 = find_footprint_conflicts(&[remove_stats], std::slice::from_ref(&set_foo));
        assert_eq!(c3.len(), 1);
        assert_eq!(c3[0].reason, "component_and_pointer_conflict");

        // Same entity delete conflicts with any op on that entity.
        let c4 = find_footprint_conflicts(&[rename_hero], &[delete_hero]);
        assert_eq!(c4.len(), 1);
        assert_eq!(c4[0].reason, "entity_delete_conflict");
    }

    #[test]
    fn apply_with_rebase_fast_path_and_disjoint_entity_rebase() {
        let (_dir, _path, mut store, base_rev) = setup_scene();

        // Fast path: commit by alex on HERO.
        let rec1 = commit_direct(
            &mut store,
            1,
            "alex",
            "req-alex-1",
            vec![AuthoringOperation::ComponentSet {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation/0".into(),
                expected: json!(0.0),
                value: json!(10.0),
            }],
        );
        // Second commit by alex adding PROP entity.
        let prop_def: engine_model::EntityDef =
            serde_json::from_value(sample_entity("Crate", 3.0)).unwrap();
        let rec2 = commit_direct(
            &mut store,
            2,
            "alex",
            "req-alex-2",
            vec![AuthoringOperation::EntityCreate {
                document_id: DOC_ID.into(),
                entity_id: PROP_ID.into(),
                entity: prop_def,
            }],
        );

        // Sam prepared an edit on ENEMY based on stale `base_rev` (2 commits behind).
        let sam_req = make_req(
            "req-sam-1",
            &base_rev,
            vec![AuthoringOperation::ComponentSet {
                document_id: DOC_ID.into(),
                entity_id: ENEMY_ID.into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation/0".into(),
                expected: json!(5.0),
                value: json!(8.0),
            }],
        );
        let outcome = apply_with_rebase(&mut store, &sam_req, &[rec1, rec2]).unwrap();
        assert!(outcome.rebased);
        assert_eq!(outcome.rebased_from.as_deref(), Some(base_rev.as_str()));
        assert_eq!(outcome.rebased_over_commits, 2);

        // Verify both Alex's and Sam's changes are present in the final scene.
        let final_scene = store.read_scene().unwrap().value;
        assert_eq!(
            final_scene["entities"][HERO_ID]["components"]["engine.transform3d@1"]["translation"]
                [0],
            json!(10.0)
        );
        assert_eq!(
            final_scene["entities"][ENEMY_ID]["components"]["engine.transform3d@1"]["translation"]
                [0],
            json!(8.0)
        );
        assert!(final_scene["entities"][PROP_ID].is_object());
    }

    #[test]
    fn apply_with_rebase_rebases_disjoint_components_pointers_and_meta_on_same_entity() {
        let (_dir, _path, mut store, base_rev) = setup_scene();

        // Commit 1: Alex moves Hero's translation.x (pointer /translation/0).
        let rec1 = commit_direct(
            &mut store,
            1,
            "alex",
            "req-alex-x",
            vec![AuthoringOperation::ComponentSet {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation/0".into(),
                expected: json!(0.0),
                value: json!(4.0),
            }],
        );

        // Commit 2: Alex reparents Hero under Enemy.
        let rec2 = commit_direct(
            &mut store,
            2,
            "alex",
            "req-alex-parent",
            vec![AuthoringOperation::EntityReparent {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: Value::Null,
                value: json!(ENEMY_ID),
            }],
        );

        // Sam (from base_rev) moves Hero's translation.y (/translation/1), renames Hero,
        // and adds a disjoint component on the exact same Hero entity!
        let sam_req = make_req(
            "req-sam-disjoint",
            &base_rev,
            vec![
                AuthoringOperation::ComponentSet {
                    document_id: DOC_ID.into(),
                    entity_id: HERO_ID.into(),
                    component: "engine.transform3d@1".into(),
                    pointer: "/translation/1".into(),
                    expected: json!(0.0),
                    value: json!(7.5),
                },
                AuthoringOperation::EntityRename {
                    document_id: DOC_ID.into(),
                    entity_id: HERO_ID.into(),
                    expected: "Hero".into(),
                    value: "Champion".into(),
                },
                AuthoringOperation::ComponentAdd {
                    document_id: DOC_ID.into(),
                    entity_id: HERO_ID.into(),
                    component: "engine.mesh@1".into(),
                    value: json!({"asset": "a".repeat(64)}),
                },
            ],
        );

        let outcome = apply_with_rebase(&mut store, &sam_req, &[rec1, rec2]).unwrap();
        assert!(outcome.rebased);
        assert_eq!(outcome.rebased_over_commits, 2);

        let final_scene = store.read_scene().unwrap().value;
        assert_eq!(final_scene["entities"][HERO_ID]["label"], json!("Champion"));
        assert_eq!(final_scene["entities"][HERO_ID]["parent"], json!(ENEMY_ID));
        assert_eq!(
            final_scene["entities"][HERO_ID]["components"]["engine.transform3d@1"]["translation"],
            json!([4.0, 7.5, 0.0])
        );
        assert_eq!(
            final_scene["entities"][HERO_ID]["components"]["engine.mesh@1"],
            json!({"asset": "a".repeat(64)})
        );
    }

    #[test]
    fn apply_with_rebase_rejects_overlapping_edits_with_structured_conflict() {
        let (_dir, _path, mut store, base_rev) = setup_scene();

        // Alex edits /translation (parent pointer of /translation/0).
        let rec1 = commit_direct(
            &mut store,
            1,
            "alex-agent",
            "req-alex-trans",
            vec![AuthoringOperation::ComponentSet {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation".into(),
                expected: json!([0.0, 0.0, 0.0]),
                value: json!([1.0, 2.0, 3.0]),
            }],
        );
        let current_rev = rec1.after_revision.clone();

        // Sam tries to edit /translation/0 from base_rev.
        let sam_req = make_req(
            "req-sam-overlap",
            &base_rev,
            vec![AuthoringOperation::ComponentSet {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation/0".into(),
                expected: json!(0.0),
                value: json!(9.0),
            }],
        );
        let err = apply_with_rebase(&mut store, &sam_req, &[rec1]).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "overlapping_edits");
        assert_eq!(err.details["base_revision"], base_rev);
        assert_eq!(err.details["current_revision"], current_rev);
        assert_eq!(err.details["conflicting_actors"], json!(["alex-agent"]));
        assert_eq!(err.details["conflicts"].as_array().unwrap().len(), 1);
        assert_eq!(err.details["conflicts"][0]["reason"], "pointer_overlap");
        assert!(err.details["retry_hint"].as_str().is_some());

        // Scene remains untouched at current_rev.
        assert_eq!(
            store.read_scene_bytes().unwrap().document_revision,
            current_rev
        );
    }

    #[test]
    fn apply_with_rebase_rejects_delete_and_scene_replace_conflicts() {
        let (_dir, _path, mut store, base_rev) = setup_scene();
        let enemy_val = store.read_scene().unwrap().value["entities"][ENEMY_ID].clone();

        // Alex deletes Enemy.
        let rec_del = commit_direct(
            &mut store,
            1,
            "alex",
            "req-del",
            vec![AuthoringOperation::EntityDelete {
                document_id: DOC_ID.into(),
                entity_id: ENEMY_ID.into(),
                expected: enemy_val,
                children: ChildrenPolicy::Reject,
            }],
        );
        let sam_edit_enemy = make_req(
            "req-sam-deleted",
            &base_rev,
            vec![AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: ENEMY_ID.into(),
                expected: "Enemy".into(),
                value: "Boss".into(),
            }],
        );
        let err = apply_with_rebase(&mut store, &sam_edit_enemy, &[rec_del]).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "overlapping_edits");
        assert_eq!(
            err.details["conflicts"][0]["reason"],
            "entity_delete_conflict"
        );

        // Now test WholeScene replace conflict.
        let before_replace = store.read_scene_bytes().unwrap().document_revision;
        let mut replacement = store.read_scene().unwrap().value;
        replacement["label"] = json!("Replaced Scene");
        let rec_replace = commit_direct(
            &mut store,
            2,
            "alex",
            "req-replace",
            vec![AuthoringOperation::SceneReplace {
                document_id: DOC_ID.into(),
                value: replacement,
            }],
        );
        let sam_rename_hero = make_req(
            "req-sam-after-replace",
            &before_replace,
            vec![AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: "Hero".into(),
                value: "Player".into(),
            }],
        );
        let err = apply_with_rebase(&mut store, &sam_rename_hero, &[rec_replace]).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "overlapping_edits");
        assert_eq!(err.details["conflicts"][0]["reason"], "whole_scene_replace");
    }

    #[test]
    fn apply_with_rebase_rejects_stale_or_non_contiguous_history() {
        let (_dir, _path, mut store, base_rev) = setup_scene();

        let rec1 = commit_direct(
            &mut store,
            1,
            "alex",
            "req-1",
            vec![AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: "Hero".into(),
                value: "Hero1".into(),
            }],
        );
        let rec2 = commit_direct(
            &mut store,
            2,
            "alex",
            "req-2",
            vec![AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: "Hero1".into(),
                value: "Hero2".into(),
            }],
        );
        let sam_req = make_req(
            "req-sam-stale",
            &base_rev,
            vec![AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: ENEMY_ID.into(),
                expected: "Enemy".into(),
                value: "Boss".into(),
            }],
        );

        // Empty history -> history_window_exceeded.
        let err = apply_with_rebase(&mut store, &sam_req, &[]).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "history_window_exceeded");
        assert_eq!(err.details["base_revision"], base_rev);
        assert_eq!(err.details["current_revision"], rec2.after_revision);

        // Truncated history missing base_rev (only rec2 present) -> history_window_exceeded.
        let err = apply_with_rebase(&mut store, &sam_req, std::slice::from_ref(&rec2)).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "history_window_exceeded");

        // Stale history tail not matching current_rev (only rec1 present) -> history_window_exceeded.
        let err = apply_with_rebase(&mut store, &sam_req, std::slice::from_ref(&rec1)).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "history_window_exceeded");

        // Non-contiguous chain (gap between commits) -> history_window_exceeded.
        let mut gapped = rec2.clone();
        gapped.before_revision = "0".repeat(64);
        let err = apply_with_rebase(&mut store, &sam_req, &[rec1, gapped]).unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "history_window_exceeded");
    }

    #[test]
    fn apply_with_rebase_surfaces_store_validation_error_after_disjoint_footprints() {
        let (_dir, _path, mut store, base_rev) = setup_scene();
        let enemy_val = store.read_scene().unwrap().value["entities"][ENEMY_ID].clone();

        // Alex deletes ENEMY_ID.
        let rec_del = commit_direct(
            &mut store,
            1,
            "alex",
            "req-del-enemy",
            vec![AuthoringOperation::EntityDelete {
                document_id: DOC_ID.into(),
                entity_id: ENEMY_ID.into(),
                expected: enemy_val,
                children: ChildrenPolicy::Reject,
            }],
        );

        // Sam reparents HERO_ID under ENEMY_ID (disjoint entity IDs, so footprints pass,
        // but SceneStore rejects the dangling parent during scene validation).
        let sam_reparent = make_req(
            "req-sam-dangling-parent",
            &base_rev,
            vec![AuthoringOperation::EntityReparent {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: Value::Null,
                value: json!(ENEMY_ID),
            }],
        );
        let err = apply_with_rebase(&mut store, &sam_reparent, &[rec_del]).unwrap_err();
        assert_eq!(err.code, "validation_failed");
        assert_eq!(err.details["rebased_from"], base_rev);
    }

    #[test]
    fn apply_with_rebase_rejects_dry_run_and_wrong_document_scope() {
        let (_dir, _path, mut store, base_rev) = setup_scene();

        let mut dry = make_req(
            "req-dry",
            &base_rev,
            vec![AuthoringOperation::EntityRename {
                document_id: DOC_ID.into(),
                entity_id: HERO_ID.into(),
                expected: "Hero".into(),
                value: "HeroDry".into(),
            }],
        );
        dry.params.dry_run = true;
        assert_eq!(
            apply_with_rebase(&mut store, &dry, &[]).unwrap_err().code,
            "unsupported_request"
        );

        let mut wrong_doc = make_req("req-wrong-doc", &base_rev, vec![]);
        wrong_doc.params.documents = BTreeMap::from([(
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into(),
            base_rev.clone(),
        )]);
        assert_eq!(
            apply_with_rebase(&mut store, &wrong_doc, &[])
                .unwrap_err()
                .code,
            "document_scope"
        );
    }

    /// ENEMY > PROP > LEAF, with HERO as an unrelated root.
    const LEAF_ID: &str = "44444444-4444-4444-8444-444444444444";
    const NEW_ID: &str = "55555555-5555-4555-8555-555555555555";

    fn child_entity(label: &str, parent: &str) -> Value {
        let mut entity = sample_entity(label, 1.0);
        entity["parent"] = json!(parent);
        entity
    }

    fn create(id: &str, entity: Value) -> AuthoringOperation {
        AuthoringOperation::EntityCreate {
            document_id: DOC_ID.into(),
            entity_id: id.into(),
            entity: serde_json::from_value(entity).unwrap(),
        }
    }

    fn reparent(id: &str, expected: Value, value: Value) -> AuthoringOperation {
        AuthoringOperation::EntityReparent {
            document_id: DOC_ID.into(),
            entity_id: id.into(),
            expected,
            value,
        }
    }

    fn move_x(id: &str, from: f64) -> AuthoringOperation {
        AuthoringOperation::ComponentSet {
            document_id: DOC_ID.into(),
            entity_id: id.into(),
            component: "engine.transform3d@1".into(),
            pointer: "/translation/0".into(),
            expected: json!(from),
            value: json!(9.0),
        }
    }

    fn delete(id: &str, expected: Value, children: ChildrenPolicy) -> AuthoringOperation {
        AuthoringOperation::EntityDelete {
            document_id: DOC_ID.into(),
            entity_id: id.into(),
            expected,
            children,
        }
    }

    fn delete_enemy(children: ChildrenPolicy) -> AuthoringOperation {
        delete(ENEMY_ID, sample_entity("Enemy", 5.0), children)
    }

    /// Commit `alice` as one record, then submit `bob` from the revision before
    /// it. Returns the outcome and the resulting scene entities.
    fn race(
        alice: Vec<AuthoringOperation>,
        bob: Vec<AuthoringOperation>,
    ) -> (Result<RebaseApplyOutcome, CliError>, Value) {
        let (_dir, _path, mut store, _) = setup_scene();
        let base = commit_direct(
            &mut store,
            1,
            "host",
            "req-hierarchy",
            vec![
                create(PROP_ID, child_entity("Prop", ENEMY_ID)),
                create(LEAF_ID, child_entity("Leaf", PROP_ID)),
            ],
        );
        let record = commit_direct(&mut store, 2, "alice", "req-alice", alice);
        let committed = store.read_scene().unwrap().value;
        let request = make_req("req-bob", &base.after_revision, bob);
        let outcome = apply_with_rebase(&mut store, &request, &[base, record]);
        let after = store.read_scene().unwrap().value;
        if outcome.is_err() {
            assert_eq!(after, committed, "rejected request must not mutate");
        }
        (outcome, after["entities"].clone())
    }

    fn assert_cascade_conflict(
        alice: Vec<AuthoringOperation>,
        bob: Vec<AuthoringOperation>,
        entity_id: &str,
    ) {
        let err = race(alice, bob).0.unwrap_err();
        assert_eq!(err.code, "collab_conflict");
        assert_eq!(err.details["reason"], "overlapping_edits");
        assert_eq!(err.details["conflicting_actors"], json!(["alice"]));
        assert_eq!(
            err.details["conflicts"],
            json!([{
                "entity_id": entity_id,
                "component": null,
                "pointer": null,
                "reason": "entity_delete_conflict",
            }])
        );
    }

    #[test]
    fn cascade_delete_conflicts_with_committed_descendant_edits() {
        for (alice, touched) in [
            (move_x(PROP_ID, 1.0), PROP_ID),
            (move_x(LEAF_ID, 1.0), LEAF_ID),
            (create(NEW_ID, child_entity("New", PROP_ID)), NEW_ID),
            (reparent(HERO_ID, Value::Null, json!(ENEMY_ID)), HERO_ID),
        ] {
            assert_cascade_conflict(
                vec![alice],
                vec![delete_enemy(ChildrenPolicy::Cascade)],
                touched,
            );
        }
    }

    #[test]
    fn cascade_delete_conflicts_when_a_descendant_moved_out() {
        for (id, parent) in [(PROP_ID, ENEMY_ID), (LEAF_ID, PROP_ID)] {
            assert_cascade_conflict(
                vec![reparent(id, json!(parent), Value::Null)],
                vec![delete_enemy(ChildrenPolicy::Cascade)],
                id,
            );
        }
        // The rescued leaf's old parent no longer exists at the current revision.
        assert_cascade_conflict(
            vec![
                reparent(LEAF_ID, json!(PROP_ID), Value::Null),
                delete(
                    PROP_ID,
                    child_entity("Prop", ENEMY_ID),
                    ChildrenPolicy::Reject,
                ),
            ],
            vec![delete_enemy(ChildrenPolicy::Cascade)],
            LEAF_ID,
        );
    }

    #[test]
    fn cascade_delete_scope_follows_earlier_operations_in_the_request() {
        // Bob pulls an entity Alice edited into the doomed subtree.
        assert_cascade_conflict(
            vec![move_x(HERO_ID, 0.0)],
            vec![
                reparent(HERO_ID, Value::Null, json!(ENEMY_ID)),
                delete_enemy(ChildrenPolicy::Cascade),
            ],
            HERO_ID,
        );
        // Or attaches it beneath an entity created in the same request.
        assert_cascade_conflict(
            vec![move_x(HERO_ID, 0.0)],
            vec![
                create(NEW_ID, child_entity("New", ENEMY_ID)),
                reparent(HERO_ID, Value::Null, json!(NEW_ID)),
                delete_enemy(ChildrenPolicy::Cascade),
            ],
            HERO_ID,
        );
        // Bob moves the edited entity out first, so Alice's edit survives.
        let (outcome, entities) = race(
            vec![move_x(PROP_ID, 1.0)],
            vec![
                reparent(PROP_ID, json!(ENEMY_ID), Value::Null),
                delete_enemy(ChildrenPolicy::Cascade),
            ],
        );
        assert!(outcome.unwrap().rebased);
        assert!(entities.get(ENEMY_ID).is_none());
        assert_eq!(
            entities[PROP_ID]["components"]["engine.transform3d@1"]["translation"][0],
            json!(9.0)
        );
    }

    #[test]
    fn cascade_delete_still_rebases_over_disjoint_edits() {
        for alice in [
            vec![move_x(HERO_ID, 0.0)],
            vec![create(NEW_ID, child_entity("New", HERO_ID))],
            // Descendants Alice already removed leave nothing to lose.
            vec![delete(
                PROP_ID,
                child_entity("Prop", ENEMY_ID),
                ChildrenPolicy::Cascade,
            )],
            vec![
                create(NEW_ID, child_entity("New", ENEMY_ID)),
                delete(
                    NEW_ID,
                    child_entity("New", ENEMY_ID),
                    ChildrenPolicy::Reject,
                ),
                move_x(HERO_ID, 0.0),
            ],
        ] {
            let (outcome, entities) = race(alice, vec![delete_enemy(ChildrenPolicy::Cascade)]);
            assert!(outcome.unwrap().rebased);
            assert!(entities.get(HERO_ID).is_some());
            for id in [ENEMY_ID, PROP_ID, LEAF_ID] {
                assert!(entities.get(id).is_none());
            }
        }
    }

    #[test]
    fn reject_delete_never_removes_committed_children() {
        // Bob empties the parent he saw; Alice's new child still blocks the delete.
        let (outcome, _) = race(
            vec![create(NEW_ID, child_entity("New", ENEMY_ID))],
            vec![
                reparent(PROP_ID, json!(ENEMY_ID), Value::Null),
                delete_enemy(ChildrenPolicy::Reject),
            ],
        );
        assert_eq!(outcome.unwrap_err().code, "entity_has_children");
    }
}
