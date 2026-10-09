//! Link records identify source ownership, not whether an individual field is
//! inherited. Local edits and overrides remain ordinary authored values.
use super::{DocumentKind, error};
use crate::{CliError, asset_pipeline::graph::AssetGraph};
use engine_features::{PREFAB_INSTANCE, PrefabLink};
use engine_model::Scene;
use serde_json::{Value, json};

pub(super) fn describe(
    graph: &AssetGraph,
    path: &str,
    scene: &Scene,
    kind: DocumentKind,
    entity_id: &str,
) -> Result<Value, CliError> {
    if kind == DocumentKind::Prefab {
        return Ok(json!({"kind":"prefab_source","source_prefab_id":scene.id,
            "source_prefab_revision":scene.revision(),"source_entity_id":entity_id,
            "source_document_path":path,"source_document_revision":graph.read_set[path].revision}));
    }
    let mut ownership: Option<Value> = None;
    for (anchor_id, entity) in &scene.entities {
        let Some(value) = entity.components.get(PREFAB_INSTANCE) else {
            continue;
        };
        let link: PrefabLink =
            serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
        let local_id = link
            .entity_map
            .iter()
            .find_map(|(local, expanded)| (expanded == entity_id).then_some(local));
        if anchor_id != entity_id && local_id.is_none() {
            continue;
        }
        if let Some(first) = &ownership {
            return Err(error(
                "invalid_query",
                "Multiple prefab links claim this entity; ownership is ambiguous",
                json!({"path":path,"entity_id":entity_id,
                    "anchor_entity_ids":[first["anchor_entity_id"],anchor_id]}),
            ));
        }
        let source = graph
            .prefabs
            .iter()
            .find(|(_, prefab)| prefab.id == link.template_id);
        let mut claim = json!({
            "kind":if anchor_id == entity_id {"prefab_instance_anchor"} else {"prefab_instance_member"},
            "anchor_entity_id":anchor_id,"instance_id":link.instance_id,
            "source_prefab_id":link.template_id,"source_prefab_revision":link.template_revision,
            "source_path":link.source,"source_entity_id":local_id,
        });
        if let Some((source_path, _)) = source {
            claim["source_document_path"] = json!(source_path);
            claim["source_document_revision"] = json!(graph.read_set[source_path].revision);
        }
        ownership = Some(claim);
    }
    Ok(ownership.unwrap_or_else(|| json!({"kind":"local"})))
}
