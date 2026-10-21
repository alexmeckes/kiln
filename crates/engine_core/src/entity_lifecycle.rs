//! Atomic structural batches and checkpointed entity incarnation identity.
use super::*;
pub const ENTITY_LIFECYCLE: &str = "engine.entity_lifecycle@1";
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntityLifecycle {
    pub(crate) serial: u64,
    /// Initial authored entities have generation zero; only live spawned IDs are stored.
    generations: BTreeMap<String, u64>,
}
impl EntityLifecycle {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.serial > MAX_TICK
            || self.generations.len() > engine_model::MAX_ENTITIES
            || self
                .generations
                .values()
                .any(|v| *v == 0 || *v > self.serial)
        {
            return Err("Invalid entity lifecycle bounds".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EntityBatch {
    pub spawn: BTreeMap<String, EntityDef>,
    /// Complete replacements of surviving entities (same incarnation).
    pub replace: BTreeMap<String, EntityDef>,
    /// Roots and their original descendants; overlap is deduplicated.
    pub despawn: BTreeSet<String>,
}
pub(crate) struct PreparedEntityBatch {
    pub staged: EngineWorld,
    pub removed: BTreeSet<String>,
    spawned: Vec<String>,
    generation: Option<u64>,
    presentation_changed: Vec<String>,
}
impl EngineWorld {
    /// Incarnation is stable through saves, changes only on committed creation.
    pub fn entity_generation(&self, id: &str) -> Option<u64> {
        self.contains(id).then(|| {
            self.resource::<EntityLifecycle>()
                .unwrap()
                .generations
                .get(id)
                .copied()
                .unwrap_or(0)
        })
    }
    pub(crate) fn next_generation(&self) -> Result<u64, String> {
        self.resource::<EntityLifecycle>()
            .unwrap()
            .serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Entity lifecycle serial exhausted".into())
    }
    pub(crate) fn record_spawn(&mut self, ids: &[String], generation: u64) {
        let lifecycle = self.resource_mut::<EntityLifecycle>().unwrap();
        lifecycle.serial = generation;
        for id in ids {
            lifecycle.generations.insert(id.clone(), generation);
        }
    }
    pub(crate) fn record_despawn(&mut self, ids: &BTreeSet<String>) {
        let lifecycle = self.resource_mut::<EntityLifecycle>().unwrap();
        for id in ids {
            lifecycle.generations.remove(id);
        }
    }
    pub(crate) fn validate_lifecycle(&self) -> Result<(), String> {
        if self
            .resource::<EntityLifecycle>()
            .unwrap()
            .generations
            .keys()
            .any(|id| !self.contains(id))
        {
            return Err("Entity lifecycle contains a non-live entity".into());
        }
        Ok(())
    }
    /// Close original hierarchy roots once for both direct and atomic removal.
    /// No index survives this immutable observation. Leaf/empty groups avoid
    /// allocating an adjacency map; deep reverse-UUID chains avoid repeated scans.
    pub(crate) fn subtree_ids(&self, roots: &BTreeSet<String>) -> BTreeSet<String> {
        if roots.is_empty()
            || !self.entities.values().any(|meta| {
                meta.parent
                    .as_ref()
                    .is_some_and(|parent| roots.contains(parent))
            })
        {
            return roots.clone();
        }
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (child, meta) in &self.entities {
            if let Some(parent) = &meta.parent {
                children
                    .entry(parent.as_str())
                    .or_default()
                    .push(child.as_str());
            }
        }
        let mut removed = BTreeSet::new();
        let mut pending: Vec<_> = roots.iter().map(String::as_str).collect();
        while let Some(next) = pending.pop() {
            if removed.insert(next.to_owned())
                && let Some(descendants) = children.get(next)
            {
                pending.extend(descendants.iter().copied());
            }
        }
        removed
    }

    /// Validate and decode the complete final scene before committing structural
    /// edits. Surviving declared references into removed subtrees must be repaired
    /// explicitly in `replace`, never silently nulled or heuristically cascaded.
    /// Game resources/events are untouched. Schedule before affected subsystem consumers;
    /// use Engine::edited_candidate for an isolated zero-time reconciled edit.
    pub fn apply_entity_batch(&mut self, batch: EntityBatch) -> Result<Vec<String>, String> {
        let prepared = self.prepare_entity_batch(batch)?;
        self.commit_entity_batch(prepared)
    }
    pub(crate) fn commit_entity_batch(
        &mut self,
        prepared: PreparedEntityBatch,
    ) -> Result<Vec<String>, String> {
        let PreparedEntityBatch {
            staged,
            removed,
            spawned,
            generation,
            presentation_changed,
        } = prepared;
        if removed.is_empty() && spawned.is_empty() && presentation_changed.is_empty() {
            return Ok(vec![]);
        }
        let relationship_deletion = self.prepare_relationship_deletion(&removed)?;
        // Capture only membership metadata for changed survivors. Never encode
        // unrelated entity values to maintain the incremental journal.
        let tracked_before: BTreeMap<_, _> = if self.change_tracking_enabled() {
            presentation_changed
                .iter()
                .filter(|id| self.contains(id))
                .map(|id| {
                    (
                        id.clone(),
                        (
                            self.parent(id).map(str::to_owned),
                            self.tracked_component_names(id),
                        ),
                    )
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        for id in &removed {
            self.record_entity_removed(id);
        }
        self.ecs = staged.ecs;
        self.entities = staged.entities;
        self.commit_relationship_deletion(relationship_deletion);
        self.record_despawn(&removed);
        if let Some(g) = generation {
            self.record_spawn(&spawned, g);
        }
        for id in &spawned {
            self.record_entity_added(id);
        }
        for (id, (parent, before)) in tracked_before {
            use change_tracking::ChangeKind;
            self.record_entity_change(&id, ChangeKind::EntityChanged);
            let after = self.tracked_component_names(&id);
            for name in before.difference(&after) {
                self.record_component_change(
                    &id,
                    name,
                    ChangeKind::ComponentRemoved {
                        component: name.clone(),
                    },
                );
            }
            for name in &after {
                let change = if before.contains(name) {
                    ChangeKind::ComponentChanged {
                        component: name.clone(),
                    }
                } else {
                    ChangeKind::ComponentAdded {
                        component: name.clone(),
                    }
                };
                self.record_component_change(&id, name, change);
            }
            if parent.as_deref() != self.parent(&id) {
                self.record_entity_change(&id, ChangeKind::ParentChanged);
                self.invalidate_world_transform(&id);
            }
        }
        self.mark_presentation_structure_change(presentation_changed);
        Ok(removed.into_iter().collect())
    }
    pub(crate) fn prepare_entity_batch(
        &self,
        batch: EntityBatch,
    ) -> Result<PreparedEntityBatch, String> {
        if batch.spawn.len() + batch.replace.len() + batch.despawn.len()
            > engine_model::MAX_ENTITIES
            || serde_json::to_vec(&batch).map_err(|e| e.to_string())?.len()
                > engine_model::MAX_JSON_BYTES
        {
            return Err("Entity batch exceeds scene count/byte bounds".into());
        }
        let mut candidate = self.scene()?;
        if batch.despawn.iter().any(|id| !self.contains(id)) {
            return Err("Unknown despawn root".into());
        }
        let removed = self.subtree_ids(&batch.despawn);
        self.prepare_relationship_deletion(&removed)?;
        if batch
            .replace
            .keys()
            .any(|id| !self.contains(id) || removed.contains(id))
            || batch
                .spawn
                .keys()
                .any(|id| self.contains(id) || batch.replace.contains_key(id))
        {
            return Err(
                "Entity batch has conflicting creation/replacement/removal identities".into(),
            );
        }
        let replaced_before: BTreeMap<_, _> = batch
            .replace
            .keys()
            .map(|id| (id.clone(), candidate.entities[id].clone()))
            .collect();
        for id in &removed {
            candidate.entities.remove(id);
        }
        candidate.entities.extend(batch.replace);
        let spawned: Vec<_> = batch.spawn.keys().cloned().collect();
        candidate.entities.extend(batch.spawn);
        for (owner, e) in &candidate.entities {
            for reference in self
                .registry
                .model
                .entity_references(e)
                .map_err(|e| serde_json::to_string(&e).unwrap())?
            {
                if removed.contains(&reference.entity_id) {
                    return Err(format!(
                        "Surviving reference from {owner} component {} at {} to removed entity {}; repair explicitly in the batch",
                        reference.component, reference.pointer, reference.entity_id
                    ));
                }
            }
        }
        let generation = if spawned.is_empty() {
            None
        } else {
            Some(self.next_generation()?)
        };
        // Private decoding keeps both existing entities and resource/backend state
        // intact even when a custom runtime codec fails after model validation.
        let staged = EngineWorld::from_scene(candidate, self.seed, self.registry.clone())?;
        // Compare codec-canonical entity values, rather than raw replacement
        // JSON (1 and 1.0, or explicit/default fields, may decode identically).
        // The original complete scene was already encoded during preparation;
        // only replaced entities need another encode after private decoding.
        let mut presentation_changed = spawned.clone();
        for (id, before) in replaced_before {
            let meta = &staged.entities[&id];
            let mut components = BTreeMap::new();
            for (name, binding) in &staged.registry.components {
                if let Some(value) = (binding.encode)(&staged.ecs, meta.entity)? {
                    components.insert(name.clone(), value);
                }
            }
            let after = EntityDef {
                label: meta.label.clone(),
                parent: meta.parent.clone(),
                components,
            };
            if before != after {
                presentation_changed.push(id);
            }
        }
        Ok(PreparedEntityBatch {
            staged,
            removed,
            spawned,
            generation,
            presentation_changed,
        })
    }
}
