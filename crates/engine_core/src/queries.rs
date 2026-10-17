//! Deterministic runtime selection and explicit, serializable change baselines.
//! Observations are caller-owned; there is no hidden cursor reset by a save.
use super::*;
const MAX_FILTERS: usize = 16;
pub const MAX_QUERY_RESULTS: usize = 512;
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimeQuery {
    pub all: Vec<String>,
    pub any: Vec<String>,
    pub without: Vec<String>,
    pub subtree: Option<String>,
    pub active_only: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryObservation {
    pub query: RuntimeQuery,
    pub scene_id: String,
    pub members: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryChanges {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub observation: QueryObservation,
}
impl EngineWorld {
    pub fn query_runtime(&self, query: &RuntimeQuery) -> Result<Vec<String>, String> {
        if query.all.len() + query.any.len() + query.without.len() > MAX_FILTERS {
            return Err("Runtime query exceeds 16 component filters".into());
        }
        for name in query.all.iter().chain(&query.any).chain(&query.without) {
            if !self.registry.components.contains_key(name) {
                return Err(format!("Unknown query component {name}"));
            }
        }
        if query.subtree.as_ref().is_some_and(|id| !self.contains(id)) {
            return Err("Unknown query subtree".into());
        }
        let mut result = Vec::new();
        for (id, meta) in &self.entities {
            let has = |name: &String| {
                self.ecs
                    .components()
                    .get_id(self.registry.components[name].ty)
                    .is_some_and(|component| self.ecs.entity(meta.entity).contains_id(component))
            };
            if !query.all.iter().all(has)
                || (!query.any.is_empty() && !query.any.iter().any(has))
                || query.without.iter().any(has)
                || (query.active_only && !self.is_entity_active(id))
            {
                continue;
            }
            if let Some(root) = &query.subtree {
                let mut current = Some(id.as_str());
                let mut found = false;
                while let Some(node) = current {
                    if node == root {
                        found = true;
                        break;
                    }
                    current = self.parent(node);
                }
                if !found {
                    continue;
                }
            }
            if result.len() == MAX_QUERY_RESULTS {
                return Err("Runtime query exceeds 512 matches; narrow its filters".into());
            }
            result.push(id.clone());
        }
        Ok(result)
    }
    pub fn observe_query(&self, query: RuntimeQuery) -> Result<QueryObservation, String> {
        let ids = self.query_runtime(&query)?;
        let scene = self.scene()?;
        let mut members = BTreeMap::new();
        for id in ids {
            let bytes = serde_json::to_vec(&(self.entity_generation(&id), &scene.entities[&id]))
                .map_err(|e| e.to_string())?;
            members.insert(id, format!("{:x}", Sha256::digest(bytes)));
        }
        Ok(QueryObservation {
            query,
            scene_id: self.scene_id().into(),
            members,
        })
    }
    pub fn query_changes(&self, previous: &QueryObservation) -> Result<QueryChanges, String> {
        if previous.scene_id != self.scene_id()
            || previous.members.len() > MAX_QUERY_RESULTS
            || previous.members.iter().any(|(id, hash)| {
                !uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == *id)
                    || hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
        {
            return Err("Invalid or foreign query observation".into());
        }
        let observation = self.observe_query(previous.query.clone())?;
        let added = observation
            .members
            .keys()
            .filter(|id| !previous.members.contains_key(*id))
            .cloned()
            .collect();
        let changed = observation
            .members
            .iter()
            .filter(|(id, hash)| previous.members.get(*id).is_some_and(|old| old != *hash))
            .map(|(id, _)| id.clone())
            .collect();
        let removed = previous
            .members
            .keys()
            .filter(|id| !observation.members.contains_key(*id))
            .cloned()
            .collect();
        Ok(QueryChanges {
            added,
            changed,
            removed,
            observation,
        })
    }
}
