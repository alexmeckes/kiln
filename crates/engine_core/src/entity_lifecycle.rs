//! Atomic structural batches and checkpointed entity incarnation identity.
use super::*;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod staging_bench;
pub const ENTITY_LIFECYCLE: &str = "engine.entity_lifecycle@1";
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntityLifecycle {
    pub(crate) serial: u64,
    /// Initial authored entities have generation zero; only live spawned IDs are stored.
    pub(crate) generations: BTreeMap<String, u64>,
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
impl EngineBuilder {
    /// Trust the currently installed component codecs for one read-only
    /// projection reuse between full step validation and a restore overlay.
    /// All component values and their serialization must be stable and free
    /// of side effects during validation. Adding another binding resets this
    /// opt-in. No validators, save encodes or public observations are skipped.
    #[doc(hidden)]
    pub fn enable_restore_overlay_reuse(&mut self) -> &mut Self {
        self.registry.reuse_restore_projection = true;
        self
    }
}

// The tick advances between world and restore validation, so live ECS borrows
// cannot cross that boundary. Carry only the document and exact omitted keys.
pub(super) struct ProjectedScene {
    scene: Scene,
    withheld: Vec<(String, String)>,
}

impl ProjectedScene {
    pub(super) fn new(scene: Scene, live: &engine_model::RuntimeValidationValues<'_>) -> Self {
        Self {
            scene,
            withheld: live
                .slots()
                .map(|(id, name)| (id.to_owned(), name.to_owned()))
                .collect(),
        }
    }

    fn rebind<'a>(
        self,
        world: &'a EngineWorld,
        replacements: &BTreeMap<String, EntityDef>,
        allowed: Option<&BTreeSet<String>>,
    ) -> Option<(Scene, engine_model::RuntimeValidationValues<'a>)> {
        let mut live = engine_model::RuntimeValidationValues::with_capacity(self.withheld.len());
        for (id, name) in self.withheld {
            if replacements.contains_key(&id) {
                continue;
            }
            // An incoming component can introduce new payload readers.
            // Fall back to a fresh projection if they need an omitted slot.
            if !allowed?.contains(&name) {
                return None;
            }
            let (id, meta) = world.entities.get_key_value(&id)?;
            let (name, binding) = world.registry.components.get_key_value(&name)?;
            live.insert_sync(id, name, (binding.read)(&world.ecs, meta.entity)?);
        }
        Some((self.scene, live))
    }
}

// Restore validators receive &EngineWorld. Never hold the lock across user code,
// and drop any unused projection even on an error or unwind.
#[derive(Default)]
pub(super) struct RestoreProjection(std::sync::Mutex<Option<Box<ProjectedScene>>>);

impl RestoreProjection {
    fn take(&self) -> Option<Box<ProjectedScene>> {
        self.0.lock().unwrap().take()
    }

    pub(super) fn with_scene<T>(
        &self,
        scene: Option<ProjectedScene>,
        validate: impl FnOnce() -> T,
    ) -> T {
        let Some(scene) = scene else {
            return validate();
        };
        struct Clear<'a>(&'a RestoreProjection);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.take();
            }
        }
        *self.0.lock().unwrap() = Some(Box::new(scene));
        let _clear = Clear(self);
        validate()
    }
}

impl EngineWorld {
    /// Incarnation is stable through saves, changes only on committed creation.
    pub fn entity_generation(&self, id: &str) -> Option<u64> {
        self.contains(id).then(|| self.entity_generation_live(id))
    }
    /// Generation of an entity already known to be live, fast-pathing 0 when no
    /// spawned incarnations are tracked.
    #[inline]
    pub(crate) fn entity_generation_live(&self, id: &str) -> u64 {
        let lifecycle = self
            .resources
            .get(ENTITY_LIFECYCLE)
            .and_then(|value| value.downcast_ref::<EntityLifecycle>())
            .unwrap();
        if lifecycle.generations.is_empty() {
            return 0;
        }
        lifecycle.generations.get(id).copied().unwrap_or(0)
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
    pub(crate) fn record_despawn_one(&mut self, id: &str) {
        let lifecycle = self.resource_mut::<EntityLifecycle>().unwrap();
        if !lifecycle.generations.is_empty() {
            lifecycle.generations.remove(id);
        }
    }
    pub(crate) fn validate_lifecycle(&self) -> Result<(), String> {
        let generations = &self.resource::<EntityLifecycle>().unwrap().generations;
        if generations.is_empty() {
            return Ok(());
        }
        if generations.len() > self.entities.len() {
            return Err("Entity lifecycle contains a non-live entity".into());
        }
        if generations.len() > 16 && generations.len() * 4 >= self.entities.len() {
            let mut live_iter = self.entities.keys();
            for gen_id in generations.keys() {
                let mut found = false;
                for live_id in live_iter.by_ref() {
                    match live_id.cmp(gen_id) {
                        std::cmp::Ordering::Less => continue,
                        std::cmp::Ordering::Equal => {
                            found = true;
                            break;
                        }
                        std::cmp::Ordering::Greater => break,
                    }
                }
                if !found {
                    return Err("Entity lifecycle contains a non-live entity".into());
                }
            }
            return Ok(());
        }
        if generations.keys().any(|id| !self.contains(id)) {
            return Err("Entity lifecycle contains a non-live entity".into());
        }
        Ok(())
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
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = staging_bench::enter(staging_bench::Phase::Commit);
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
        self.detach_hierarchy(removed.iter().chain(&presentation_changed).cloned());
        self.ecs = staged.ecs;
        // A boundary tick of the old ECS world means nothing in the new one.
        self.tick_dirty.mark_world_swapped();
        let old_entities = std::mem::replace(&mut self.entities, staged.entities);
        self.entity_index = staged.entity_index;
        self.remap_hierarchy_after_ecs_swap(&old_entities);
        self.attach_hierarchy(presentation_changed.iter().cloned());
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

    /// Validate a candidate scene with complete entity definitions added or
    /// replaced by ID. Runs the installed component and scene validators only.
    /// This neither commits a batch nor checks lifecycle or resource invariants.
    pub fn validate_scene_overlay(
        &self,
        definitions: &BTreeMap<String, EntityDef>,
    ) -> Result<Vec<engine_model::Diagnostic>, String> {
        let live_names = self.overlay_live_components(definitions.values());
        let reused = self
            .restore_projection
            .take()
            .and_then(|projection| projection.rebind(self, definitions, live_names.as_ref()));
        let (mut scene, live) = match reused {
            Some(pair) => pair,
            None => {
                self.project_untouched_entities(&BTreeSet::new(), definitions, live_names.as_ref())?
            }
        };
        scene.entities.extend(definitions.clone());
        Ok(if live.is_empty() {
            scene.validate_with_registry(&self.registry.model)
        } else {
            scene.validate_runtime_projection(&self.registry.model, &live)
        })
    }

    // Include both old and incoming component names. A replacement may
    // introduce a reader of any survivor's payload. Keeping obsolete names
    // can only select a more conservative projection.
    pub(crate) fn overlay_live_components<'a>(
        &self,
        definitions: impl Iterator<Item = &'a EntityDef>,
    ) -> Option<BTreeSet<String>> {
        let (_, mut present) = self.present_codecs_and_names();
        for entity in definitions {
            present.extend(entity.components.keys().map(String::as_str));
        }
        let names = self.registry.model.runtime_validation_components(&present);
        (!names.is_empty()).then_some(names)
    }

    pub(crate) fn prepare_entity_batch(
        &self,
        batch: EntityBatch,
    ) -> Result<PreparedEntityBatch, String> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = staging_bench::enter(staging_bench::Phase::Preparation);
        if batch.spawn.len() + batch.replace.len() + batch.despawn.len()
            > engine_model::MAX_ENTITIES
            || canonical_hash::json_byte_len(&batch)? > engine_model::MAX_JSON_BYTES
        {
            return Err("Entity batch exceeds scene count/byte bounds".into());
        }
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
        let mut replaced_before = BTreeMap::new();
        for id in batch.replace.keys() {
            replaced_before.insert(id.clone(), self.encode_entity(id, true)?);
        }
        let (_, mut present_all) = self.present_codecs_and_names();
        for entity in batch.replace.values().chain(batch.spawn.values()) {
            present_all.extend(entity.components.keys().map(String::as_str));
        }
        let any_ref_components = present_all
            .iter()
            .any(|name| self.registry.model.component_has_entity_references(name));
        let mut live_names = self
            .registry
            .model
            .runtime_validation_components(&present_all);
        if !removed.is_empty() && any_ref_components {
            // Components declaring `entity_references` need JSON values for the
            // surviving-reference scan below; all other live components stay withheld.
            live_names.retain(|name| !self.registry.model.component_has_entity_references(name));
        }
        let live_names = (!live_names.is_empty()).then_some(live_names);
        let (mut candidate, live) =
            self.project_untouched_entities(&removed, &batch.replace, live_names.as_ref())?;
        let replace_ids: Vec<_> = batch.replace.keys().cloned().collect();
        candidate.entities.extend(batch.replace);
        let spawned: Vec<_> = batch.spawn.keys().cloned().collect();
        candidate.entities.extend(batch.spawn);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_references = staging_bench::enter(staging_bench::Phase::ReferenceValidation);
        if any_ref_components {
            if removed.is_empty() {
                for owner in replace_ids.iter().chain(&spawned) {
                    let e = &candidate.entities[owner];
                    self.registry
                        .model
                        .entity_references(e)
                        .map_err(|e| serde_json::to_string(&e).unwrap())?;
                }
            } else {
                for (owner, e) in &candidate.entities {
                    for reference in self
                        .registry
                        .model
                        .entity_references(e)
                        .map_err(|e| serde_json::to_string(&e).unwrap())?
                    {
                        if removed.contains(&reference.entity_id)
                            && !self
                                .registry
                                .model
                                .retain_entity_reference_on_delete(&reference)
                        {
                            return Err(format!(
                                "Surviving reference from {owner} component {} at {} to removed entity {}; repair explicitly in the batch",
                                reference.component, reference.pointer, reference.entity_id
                            ));
                        }
                    }
                }
            }
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_references);
        let errors = {
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let _staging_phase = staging_bench::enter(staging_bench::Phase::ModelValidation);
            if live.is_empty() {
                candidate.validate_with_registry(&self.registry.model)
            } else {
                candidate.validate_runtime_projection(&self.registry.model, &live)
            }
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        let generation = if spawned.is_empty() {
            None
        } else {
            Some(self.next_generation()?)
        };
        let mut replace_defs = BTreeMap::new();
        for id in &replace_ids {
            replace_defs.insert(
                id.clone(),
                candidate.entities.remove(id).expect("Replaced entity"),
            );
        }
        let mut spawn_defs = BTreeMap::new();
        for id in &spawned {
            spawn_defs.insert(
                id.clone(),
                candidate.entities.remove(id).expect("Spawned entity"),
            );
        }
        drop(live);
        drop(candidate);
        // Private staging copies untouched entities directly from live ECS and
        // decodes only replaced/spawned entities, keeping existing entities and
        // resource/backend state intact if a custom runtime codec fails.
        let staged = self.stage_copied_world(&removed, replace_defs, spawn_defs)?;
        // Compare codec-canonical entity values, rather than raw replacement
        // JSON (1 and 1.0, or explicit/default fields, may decode identically).
        // Only replaced entities need encoding before and after private staging.
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_comparison = staging_bench::enter(staging_bench::Phase::ReplacementComparison);
        let mut presentation_changed = spawned.clone();
        for (id, before) in replaced_before {
            let after = staged.encode_entity(&id, false)?;
            if before != after {
                presentation_changed.push(id);
            }
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_comparison);
        Ok(PreparedEntityBatch {
            staged,
            removed,
            spawned,
            generation,
            presentation_changed,
        })
    }
}
