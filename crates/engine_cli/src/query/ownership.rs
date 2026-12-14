//! Link records identify source ownership, not whether an individual field is
//! inherited. Local edits and overrides remain ordinary authored values.
use super::{DocumentKind, error};
use crate::{CliError, asset_pipeline::graph::AssetGraph};
use engine_features::{PREFAB_COMPOSITION, PREFAB_INSTANCE, PrefabLink, prefab_source_revision};
use engine_model::Scene;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

enum ClaimState {
    Single(Value),
    Ambiguous(String, String),
}

struct PrefabMeta {
    scene_revision: String,
    source_revision: Option<String>,
}

/// Per-page cache indexing prefab ownership claims once per scene/prefab document
/// instead of rescanning every entity and deserializing every `PrefabLink` per row.
#[derive(Default)]
pub(super) struct OwnershipCache<'a> {
    prefabs_by_id: HashMap<&'a str, &'a str>,
    prefabs_indexed: bool,
    prefab_meta: HashMap<&'a str, PrefabMeta>,
    scene_claims: HashMap<&'a str, HashMap<String, ClaimState>>,
}

impl<'a> OwnershipCache<'a> {
    fn ensure_prefab_ids(&mut self, graph: &'a AssetGraph) {
        if !self.prefabs_indexed {
            for (path, prefab) in &graph.prefabs {
                self.prefabs_by_id
                    .entry(prefab.id.as_str())
                    .or_insert(path.as_str());
            }
            self.prefabs_indexed = true;
        }
    }

    pub(super) fn describe(
        &mut self,
        graph: &'a AssetGraph,
        path: &'a str,
        scene: &'a Scene,
        kind: DocumentKind,
        entity_id: &str,
    ) -> Result<Value, CliError> {
        if kind == DocumentKind::Prefab {
            if !self.prefab_meta.contains_key(path) {
                let source_revision = match graph
                    .prefab_sources
                    .get(path)
                    .filter(|source| source.composition.is_some())
                {
                    Some(source) => {
                        Some(prefab_source_revision(source).map_err(crate::runtime_error)?)
                    }
                    None => None,
                };
                self.prefab_meta.insert(
                    path,
                    PrefabMeta {
                        scene_revision: scene.revision(),
                        source_revision,
                    },
                );
            }
            let meta = &self.prefab_meta[path];
            let mut ownership = json!({"kind":"prefab_source","source_prefab_id":scene.id,
                "source_prefab_revision":meta.scene_revision,"source_entity_id":entity_id,
                "source_document_path":path,"source_document_revision":graph.read_set[path].revision});
            if let Some(source) = graph
                .prefab_sources
                .get(path)
                .filter(|source| source.composition.is_some())
            {
                ownership["projection"] = json!("resolved_prefab");
                ownership["effective_entity_id"] = json!(entity_id);
                ownership["source_entity_id"] = if source.entities.contains_key(entity_id) {
                    json!(entity_id)
                } else {
                    Value::Null
                };
                ownership["source_revision"] = json!(meta.source_revision.as_deref());
                ownership["provenance_operation"] = json!("prefab.inspect");
            }
            return Ok(ownership);
        }

        if !self.scene_claims.contains_key(path) {
            self.ensure_prefab_ids(graph);
            let mut claims: HashMap<String, ClaimState> = HashMap::new();
            for (anchor_id, entity) in &scene.entities {
                let Some(value) = entity.components.get(PREFAB_INSTANCE) else {
                    continue;
                };
                let link = PrefabLink::deserialize(value).map_err(crate::serialization_error)?;
                let source_path = self.prefabs_by_id.get(link.template_id.as_str()).copied();
                let source_doc_rev = source_path.map(|sp| &graph.read_set[sp].revision);
                let composition_root = entity
                    .components
                    .get(PREFAB_COMPOSITION)
                    .map(|composition| composition["root"].clone());

                let mut record_claim = |target_id: &str, local_id: Option<&str>| {
                    let is_anchor = anchor_id == target_id;
                    match claims.get_mut(target_id) {
                        Some(ClaimState::Ambiguous(..)) => {}
                        Some(state @ ClaimState::Single(_)) => {
                            let first_anchor = match state {
                                ClaimState::Single(existing) => existing["anchor_entity_id"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_owned(),
                                ClaimState::Ambiguous(..) => unreachable!(),
                            };
                            *state = ClaimState::Ambiguous(first_anchor, anchor_id.clone());
                        }
                        None => {
                            let mut claim = json!({
                                "kind": if is_anchor { "prefab_instance_anchor" } else { "prefab_instance_member" },
                                "anchor_entity_id": anchor_id,
                                "instance_id": link.instance_id,
                                "source_prefab_id": link.template_id,
                                "source_prefab_revision": link.template_revision,
                                "source_path": link.source,
                                "source_entity_id": local_id,
                            });
                            if let (Some(sp), Some(rev)) = (source_path, source_doc_rev) {
                                claim["source_document_path"] = json!(sp);
                                claim["source_document_revision"] = json!(rev);
                            }
                            if let Some(root) = &composition_root {
                                claim["composition_root"] = root.clone();
                                claim["provenance_operation"] = json!("prefab.inspect");
                            }
                            claims.insert(target_id.to_owned(), ClaimState::Single(claim));
                        }
                    }
                };

                // Record the anchor (with its mapped local_id if present in entity_map)
                // and every distinct member in entity_map.
                let anchor_local = link.entity_map.iter().find_map(|(local, expanded)| {
                    (expanded == anchor_id).then_some(local.as_str())
                });
                record_claim(anchor_id, anchor_local);
                for (local, expanded) in &link.entity_map {
                    if expanded != anchor_id {
                        record_claim(expanded, Some(local.as_str()));
                    }
                }
            }
            self.scene_claims.insert(path, claims);
        }

        match self.scene_claims[path].get(entity_id) {
            Some(ClaimState::Single(claim)) => Ok(claim.clone()),
            Some(ClaimState::Ambiguous(first, second)) => Err(error(
                "invalid_query",
                "Multiple prefab links claim this entity; ownership is ambiguous",
                json!({"path":path,"entity_id":entity_id,
                    "anchor_entity_ids":[first,second]}),
            )),
            None => Ok(json!({"kind":"local"})),
        }
    }
}
