//! Typed, bounded directed edges between live entity incarnations. Edges are
//! scene-local authority; forward/reverse indexes are derived, never saved.
use super::*;
use crate::deferred_commands::EntityLifetime;
use std::marker::PhantomData;

pub const RELATIONSHIPS: &str = "engine.relationships@1";
pub const MAX_RELATIONSHIP_KINDS: usize = 16;
pub const MAX_RELATIONSHIP_EDGES: usize = 1024;
pub const MAX_TOTAL_RELATIONSHIP_EDGES: usize = 4096;
pub const MAX_RELATIONSHIP_BYTES: usize = 512 * 1024;

/// A distinct Rust type and versioned name identify a relation kind. This does
/// not declare hierarchy, transform inheritance or game-specific ownership.
pub trait Relationship: Send + Sync + 'static {
    const NAME: &'static str;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipDeletePolicy {
    Drop,
    Reject,
}

/// Both cardinalities and the total capacity are hard bounds, never truncation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipConfig {
    pub max_edges: usize,
    pub max_targets_per_source: usize,
    pub max_sources_per_target: usize,
    pub on_source_delete: RelationshipDeletePolicy,
    pub on_target_delete: RelationshipDeletePolicy,
}
impl Default for RelationshipConfig {
    fn default() -> Self {
        Self {
            max_edges: MAX_RELATIONSHIP_EDGES,
            max_targets_per_source: MAX_RELATIONSHIP_EDGES,
            max_sources_per_target: MAX_RELATIONSHIP_EDGES,
            on_source_delete: RelationshipDeletePolicy::Drop,
            on_target_delete: RelationshipDeletePolicy::Drop,
        }
    }
}
impl RelationshipConfig {
    fn validate(&self) -> Result<(), String> {
        if self.max_edges == 0
            || self.max_edges > MAX_RELATIONSHIP_EDGES
            || self.max_targets_per_source == 0
            || self.max_targets_per_source > self.max_edges
            || self.max_sources_per_target == 0
            || self.max_sources_per_target > self.max_edges
        {
            return Err(
                "Relationship capacity must be 1..1024 and cardinalities within capacity".into(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipEdge {
    pub source: EntityLifetime,
    pub target: EntityLifetime,
}
#[derive(Clone, Default)]
struct Indexes {
    forward: BTreeMap<String, BTreeSet<String>>,
    reverse: BTreeMap<String, BTreeSet<String>>,
}
#[derive(Clone, Serialize)]
struct Table {
    config: RelationshipConfig,
    edges: Vec<RelationshipEdge>,
    #[serde(skip)]
    indexes: Indexes,
}
impl<'de> Deserialize<'de> for Table {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            config: RelationshipConfig,
            edges: Vec<RelationshipEdge>,
        }
        let wire = Wire::deserialize(d)?;
        if wire.edges.len() > MAX_RELATIONSHIP_EDGES {
            return Err(serde::de::Error::custom(
                "Relationship edge capacity exceeded",
            ));
        }
        let mut table = Self {
            config: wire.config,
            edges: wire.edges,
            indexes: Indexes::default(),
        };
        table.reindex();
        table.validate().map_err(serde::de::Error::custom)?;
        Ok(table)
    }
}
impl Table {
    fn reindex(&mut self) {
        self.indexes = Indexes::default();
        for edge in &self.edges {
            self.indexes
                .forward
                .entry(edge.source.entity_id.clone())
                .or_default()
                .insert(edge.target.entity_id.clone());
            self.indexes
                .reverse
                .entry(edge.target.entity_id.clone())
                .or_default()
                .insert(edge.source.entity_id.clone());
        }
    }
    fn validate(&self) -> Result<(), String> {
        self.config.validate()?;
        if self.edges.len() > self.config.max_edges
            || self
                .indexes
                .forward
                .values()
                .any(|v| v.len() > self.config.max_targets_per_source)
            || self
                .indexes
                .reverse
                .values()
                .any(|v| v.len() > self.config.max_sources_per_target)
        {
            return Err("Relationship edge/cardinality capacity exceeded".into());
        }
        let mut previous = None;
        for edge in &self.edges {
            let pair = (&edge.source.entity_id, &edge.target.entity_id);
            if previous.is_some_and(|p| p >= pair) {
                return Err(
                    "Relationship edges must be unique and in source/target UUID order".into(),
                );
            }
            for endpoint in [&edge.source, &edge.target] {
                if endpoint.generation > MAX_TICK
                    || !engine_model::is_canonical_uuid(&endpoint.entity_id)
                {
                    return Err("Invalid relationship endpoint lifetime".into());
                }
            }
            previous = Some(pair);
        }
        Ok(())
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Relationships {
    kinds: BTreeMap<String, Table>,
}
impl Relationships {
    fn validate(&self) -> Result<(), String> {
        if self.kinds.len() > MAX_RELATIONSHIP_KINDS
            || self.kinds.values().map(|t| t.edges.len()).sum::<usize>()
                > MAX_TOTAL_RELATIONSHIP_EDGES
            || crate::canonical_hash::json_byte_len(self)? > MAX_RELATIONSHIP_BYTES
        {
            return Err("Relationship store exceeds bounded storage".into());
        }
        for table in self.kinds.values() {
            table.validate()?;
        }
        Ok(())
    }
    fn configs(&self) -> Value {
        self.kinds
            .iter()
            .map(|(name, table)| (name.clone(), json!(table.config)))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }
}
struct Kind<T>(PhantomData<fn() -> T>);

fn validate_world(w: &EngineWorld) -> Result<(), String> {
    let graph = w
        .resource::<Relationships>()
        .ok_or("Missing relationship store")?;
    graph.validate()?;
    // Saved configuration is never permitted to redefine registered policies or
    // omit a kind. Catalog identity and this check independently bind the contract.
    if graph.configs()
        != w.registry.resources[RELATIONSHIPS].descriptor["relationship_contract"]["kinds"]
    {
        return Err("Relationship kinds/configuration differ from registration".into());
    }
    for table in graph.kinds.values() {
        for edge in &table.edges {
            for endpoint in [&edge.source, &edge.target] {
                if w.entity_lifetime(&endpoint.entity_id).as_ref() != Some(endpoint) {
                    return Err("Relationship endpoint incarnation is not live".into());
                }
            }
        }
    }
    Ok(())
}
impl EngineBuilder {
    /// Register a relation kind without running startup or installing a system.
    /// The first kind opts the application into the checkpointed scene resource.
    pub fn register_relationship<T: Relationship>(
        &mut self,
        config: RelationshipConfig,
    ) -> Result<&mut Self, String> {
        config.validate()?;
        if T::NAME.is_empty()
            || T::NAME.len() > 96
            || T::NAME.chars().any(char::is_control)
            || self.extension::<Kind<T>>().is_some()
            || self.registry.extensions.contains_key(T::NAME)
        {
            return Err("Invalid or duplicate relationship registration".into());
        }
        let mut graph = if let Some(binding) = self.registry.resources.get(RELATIONSHIPS) {
            (binding.initial)()
                .downcast::<Relationships>()
                .map_err(|_| "Reserved relationship resource name is already in use")?
                .as_ref()
                .clone()
        } else {
            Relationships::default()
        };
        if graph.kinds.len() >= MAX_RELATIONSHIP_KINDS || graph.kinds.contains_key(T::NAME) {
            return Err("Relationship kind capacity or duplicate name".into());
        }
        graph.kinds.insert(
            T::NAME.into(),
            Table {
                config: config.clone(),
                edges: vec![],
                indexes: Indexes::default(),
            },
        );
        graph.validate()?;
        self.register_extension(
            T::NAME,
            json!({"relationship": config, "version": 1}),
            Kind::<T>(PhantomData),
        )?;
        if !self.registry.resources.contains_key(RELATIONSHIPS) {
            self.register_resource(RELATIONSHIPS, graph.clone(), Relationships::validate)?;
        }
        let binding = self.registry.resources.get_mut(RELATIONSHIPS).unwrap();
        binding.descriptor["initial"] = json!(graph);
        binding.descriptor["relationship_contract"] = json!({
            "version": 1, "endpoints": "live_incarnation", "order": "source_then_target_uuid",
            "max_kinds": MAX_RELATIONSHIP_KINDS, "max_total_edges": MAX_TOTAL_RELATIONSHIP_EDGES,
            "max_bytes": MAX_RELATIONSHIP_BYTES, "kinds": graph.configs(),
        });
        binding.initial = Arc::new(move || Box::new(graph.clone()));
        Ok(self)
    }
}

impl EngineWorld {
    pub(crate) fn validate_relationships(&self) -> Result<(), String> {
        if self.resource::<Relationships>().is_some() {
            validate_world(self)?;
        }
        Ok(())
    }
    fn relationship_table<T: Relationship>(&self) -> Result<&Table, String> {
        if self.extension::<Kind<T>>().is_none() {
            return Err("Unregistered relationship kind".into());
        }
        self.resource::<Relationships>()
            .and_then(|g| g.kinds.get(T::NAME))
            .ok_or_else(|| "Missing registered relationship kind".into())
    }
    fn check_relationship_endpoint(&self, endpoint: &EntityLifetime) -> Result<(), String> {
        if self.entity_lifetime(&endpoint.entity_id).as_ref() != Some(endpoint) {
            return Err("Relationship endpoint incarnation is not live".into());
        }
        Ok(())
    }
    /// Idempotently add a directed edge. Failure changes neither edges nor indexes.
    /// Self edges and cycles are allowed; hierarchy and game policy are separate.
    pub fn add_relationship<T: Relationship>(
        &mut self,
        source: &EntityLifetime,
        target: &EntityLifetime,
    ) -> Result<bool, String> {
        self.check_relationship_endpoint(source)?;
        self.check_relationship_endpoint(target)?;
        let table = self.relationship_table::<T>()?;
        let pair = (&source.entity_id, &target.entity_id);
        let position = match table
            .edges
            .binary_search_by(|e| (&e.source.entity_id, &e.target.entity_id).cmp(&pair))
        {
            Ok(_) => return Ok(false),
            Err(p) => p,
        };
        let mut candidate = self.resource::<Relationships>().unwrap().clone();
        let table = candidate.kinds.get_mut(T::NAME).unwrap();
        table.edges.insert(
            position,
            RelationshipEdge {
                source: source.clone(),
                target: target.clone(),
            },
        );
        table.reindex();
        candidate.validate()?;
        *self.resource_mut::<Relationships>().unwrap() = candidate;
        Ok(true)
    }
    /// Remove exactly this live pair; stale tickets never address replacements.
    pub fn remove_relationship<T: Relationship>(
        &mut self,
        source: &EntityLifetime,
        target: &EntityLifetime,
    ) -> Result<bool, String> {
        self.check_relationship_endpoint(source)?;
        self.check_relationship_endpoint(target)?;
        let table = self.relationship_table::<T>()?;
        let Ok(position) = table.edges.binary_search_by(|e| {
            (&e.source.entity_id, &e.target.entity_id).cmp(&(&source.entity_id, &target.entity_id))
        }) else {
            return Ok(false);
        };
        let table = self
            .resource_mut::<Relationships>()
            .unwrap()
            .kinds
            .get_mut(T::NAME)
            .unwrap();
        table.edges.remove(position);
        table.reindex();
        Ok(true)
    }
    /// Indexed forward query in target UUID order, bounded by registered cardinality.
    pub fn relationship_targets<T: Relationship>(
        &self,
        source: &EntityLifetime,
    ) -> Result<Vec<EntityLifetime>, String> {
        self.check_relationship_endpoint(source)?;
        let table = self.relationship_table::<T>()?;
        table
            .indexes
            .forward
            .get(&source.entity_id)
            .into_iter()
            .flatten()
            .map(|id| {
                self.entity_lifetime(id)
                    .ok_or_else(|| "Relationship target is not live".into())
            })
            .collect()
    }
    /// Indexed reverse query in source UUID order, bounded by registered cardinality.
    pub fn relationship_sources<T: Relationship>(
        &self,
        target: &EntityLifetime,
    ) -> Result<Vec<EntityLifetime>, String> {
        self.check_relationship_endpoint(target)?;
        let table = self.relationship_table::<T>()?;
        table
            .indexes
            .reverse
            .get(&target.entity_id)
            .into_iter()
            .flatten()
            .map(|id| {
                self.entity_lifetime(id)
                    .ok_or_else(|| "Relationship source is not live".into())
            })
            .collect()
    }
    /// Complete canonical edge observation for one kind (at most 1024 entries).
    pub fn relationships<T: Relationship>(&self) -> Result<Vec<RelationshipEdge>, String> {
        Ok(self.relationship_table::<T>()?.edges.clone())
    }
    pub(crate) fn prepare_relationship_deletion(
        &self,
        removed: &BTreeSet<String>,
    ) -> Result<Option<RelationshipDeletion>, String> {
        if removed.is_empty() {
            return Ok(None);
        }
        self.prepare_relationship_deletion_matching(|id| removed.contains(id))
    }
    pub(crate) fn prepare_relationship_deletion_one(
        &self,
        removed_id: &str,
    ) -> Result<Option<RelationshipDeletion>, String> {
        self.prepare_relationship_deletion_matching(|id| id == removed_id)
    }
    fn prepare_relationship_deletion_matching(
        &self,
        is_removed: impl Fn(&str) -> bool,
    ) -> Result<Option<RelationshipDeletion>, String> {
        let Some(graph) = self.resource::<Relationships>() else {
            return Ok(None);
        };
        validate_world(self)?;
        let mut candidate = graph.clone();
        let mut changed = false;
        for (kind, table) in &mut candidate.kinds {
            for edge in &table.edges {
                if (is_removed(&edge.source.entity_id)
                    && table.config.on_source_delete == RelationshipDeletePolicy::Reject)
                    || (is_removed(&edge.target.entity_id)
                        && table.config.on_target_delete == RelationshipDeletePolicy::Reject)
                {
                    return Err(format!(
                        "Relationship {kind} rejects endpoint deletion; remove its edge explicitly"
                    ));
                }
            }
            let before = table.edges.len();
            table
                .edges
                .retain(|e| !is_removed(&e.source.entity_id) && !is_removed(&e.target.entity_id));
            if before != table.edges.len() {
                table.reindex();
                changed = true;
            }
        }
        Ok(changed.then_some(RelationshipDeletion(candidate)))
    }
    pub(crate) fn commit_relationship_deletion(&mut self, plan: Option<RelationshipDeletion>) {
        if let Some(RelationshipDeletion(candidate)) = plan {
            *self.resource_mut::<Relationships>().unwrap() = candidate;
        }
    }
}
/// Preflight computes all policy decisions before any structural/resource writes.
pub(crate) struct RelationshipDeletion(Relationships);
