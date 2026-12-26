use crate::{ComponentBinding, EngineWorld, change_tracking, is_valid_label, world_validation};
use engine_model::EntityDef;
use std::collections::{BTreeMap, BTreeSet};

impl EngineWorld {
    pub fn spawn(&mut self, id: &str, entity: EntityDef) -> Result<(), String> {
        self.spawn_batch(BTreeMap::from([(id.to_owned(), entity)]))
    }
    /// Spawn a mutually referencing group, validating its final combined scene.
    /// Existing entities cannot be replaced. If any runtime codec fails, all
    /// entities inserted by this call are removed; existing entities, resources
    /// and events remain unchanged. This cannot undo external effects in custom
    /// Deserialize implementations, which must be pure like other codecs.
    pub fn spawn_batch(&mut self, entities: BTreeMap<String, EntityDef>) -> Result<(), String> {
        // A no-op must not serialize unrelated entities or invalidate history.
        // Normal tick validation still checks any earlier gameplay writes.
        if entities.is_empty() {
            return Ok(());
        }
        if entities.keys().any(|id| self.entities.contains_key(id)) {
            return Err("Entity ID already exists".into());
        }
        let entities = if self.validate_spawn_candidate(&entities)? {
            entities
        } else {
            let live_names = self.overlay_live_components(entities.values());
            let (mut candidate, live) = self.project_untouched_entities(
                &BTreeSet::new(),
                &BTreeMap::new(),
                live_names.as_ref(),
            )?;
            let incoming_ids: Vec<String> = entities.keys().cloned().collect();
            candidate.entities.extend(entities);
            let errors = if live.is_empty() {
                candidate.validate_with_registry(&self.registry.model)
            } else {
                candidate.validate_runtime_projection(&self.registry.model, &live)
            };
            if !errors.is_empty() {
                return Err(serde_json::to_string(&errors).unwrap());
            }
            let mut recovered = BTreeMap::new();
            for id in incoming_ids {
                recovered.insert(
                    id.clone(),
                    candidate.entities.remove(&id).expect("Incoming entity"),
                );
            }
            recovered
        };
        let generation = if entities.is_empty() {
            None
        } else {
            Some(self.next_generation()?)
        };
        let mut inserted: Vec<String> = Vec::with_capacity(entities.len());
        let mut inserted_handles: Vec<crate::EntityHandle> = Vec::with_capacity(entities.len());
        let mut touched_components: Vec<bevy_ecs::component::ComponentId> = Vec::new();
        for (id, definition) in entities {
            if let Err(error) = self.insert_entity(&id, definition) {
                for id in inserted {
                    if let Some(meta) = self.entities.remove(&id) {
                        self.ecs.despawn(meta.entity);
                    }
                }
                return Err(error);
            }
            if let Some((handle, entity)) = self.entities.lookup(&id) {
                inserted_handles.push(handle);
                for &comp_id in self.ecs.entity(entity).archetype().components() {
                    if !touched_components.contains(&comp_id) {
                        touched_components.push(comp_id);
                    }
                }
            }
            inserted.push(id);
        }
        if let Some(generation) = generation {
            self.bump_topology_for_components(&touched_components);
            for handle in inserted_handles {
                self.tick_dirty.record_spawned_handle(handle);
            }
            self.attach_hierarchy(inserted.iter().cloned());
            self.record_spawn(&inserted, generation);
            for id in &inserted {
                self.record_entity_added(id);
            }
            // Invalidate only after commit: a failed batch must retain the live
            // world's history. IDs alone cannot detect same-tick replacements.
            self.mark_presentation_structure_change(inserted);
        }
        Ok(())
    }
    /// Validate incoming spawn definitions against the live world without cloning
    /// or JSON-serializing untouched entities when possible.
    pub(crate) fn validate_spawn_definitions(
        &self,
        incoming: &BTreeMap<String, EntityDef>,
    ) -> Result<(), String> {
        if self.validate_spawn_candidate(incoming)? {
            return Ok(());
        }
        let live_names = self.overlay_live_components(incoming.values());
        let (mut scene, live) = self.project_untouched_entities(
            &BTreeSet::new(),
            &BTreeMap::new(),
            live_names.as_ref(),
        )?;
        scene.entities.extend(incoming.clone());
        let errors = if live.is_empty() {
            scene.validate_with_registry(&self.registry.model)
        } else {
            scene.validate_runtime_projection(&self.registry.model, &live)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        Ok(())
    }
    /// Zero-`Scene` fast path for validating a spawn batch when no scene validators
    /// are active and all present existing components are live-validated. Returns
    /// `Ok(false)` on any diagnostic, active scene validator, or ineligible value
    /// so the caller falls back to the full projection with exact error ordering.
    fn validate_spawn_candidate(
        &self,
        incoming: &BTreeMap<String, EntityDef>,
    ) -> Result<bool, String> {
        if self.entities.len() + incoming.len() > engine_model::MAX_ENTITIES {
            return Ok(false);
        }
        let (present_codecs, mut present) = self.present_codecs_and_names();
        for def in incoming.values() {
            present.extend(def.components.keys().map(String::as_str));
        }
        let live_names = self.registry.model.runtime_validation_components(&present);
        let Some(direct_codecs) = self.direct_live_codecs(&present_codecs, &present, &live_names)
        else {
            return Ok(false);
        };
        let check_incoming_surface_owners = present.contains("engine.surface@1");
        let check_incoming_sprite_conflicts = present.contains("engine.sprite@1");
        let mut any_incoming_parent = false;
        for (id, def) in incoming {
            if !engine_model::is_canonical_uuid(id)
                || id == &self.scene_id
                || !is_valid_label(&def.label)
                || def.components.len() > engine_model::MAX_COMPONENTS_PER_ENTITY
            {
                return Ok(false);
            }
            if check_incoming_sprite_conflicts
                && def.components.contains_key("engine.sprite@1")
                && (def.components.contains_key(engine_model::SHAPE)
                    || def.components.contains_key("engine.mesh@1"))
            {
                return Ok(false);
            }
            if check_incoming_surface_owners
                && def.components.contains_key("engine.surface@1")
                && !world_validation::SURFACE_SUPPORTED_GEOMETRY
                    .iter()
                    .any(|name| def.components.contains_key(*name))
            {
                return Ok(false);
            }
            if let Some(parent) = &def.parent {
                any_incoming_parent = true;
                if !engine_model::is_canonical_uuid(parent)
                    || (!self.entities.contains_key(parent) && !incoming.contains_key(parent))
                {
                    return Ok(false);
                }
            }
            let mut asset_components = 0usize;
            for (comp_name, value) in &def.components {
                if self
                    .registry
                    .model
                    .component_has_asset_references(comp_name)
                {
                    asset_components += 1;
                    if asset_components >= 2 {
                        return Ok(false);
                    }
                }
                if !self
                    .registry
                    .model
                    .validate_component(comp_name, value)
                    .is_empty()
                {
                    return Ok(false);
                }
                if self
                    .registry
                    .model
                    .component_requires(comp_name)
                    .iter()
                    .any(|req| !def.components.contains_key(req))
                {
                    return Ok(false);
                }
            }
        }
        if any_incoming_parent {
            let mut seen = Vec::new();
            for (start, def) in incoming {
                if def.parent.is_none() {
                    continue;
                }
                seen.clear();
                let mut current = Some(start.as_str());
                while let Some(id) = current {
                    if seen.contains(&id) {
                        return Ok(false);
                    }
                    seen.push(id);
                    // Once we leave `incoming` into `self.entities`, a cycle cannot
                    // re-enter `incoming` because `validate_direct_live_filtered`
                    // verifies no existing entity has a dangling parent outside `self.entities`.
                    current = incoming.get(id).and_then(|e| e.parent.as_deref());
                }
            }
        }
        Ok(self
            .validate_direct_live_filtered(&direct_codecs, |_| false, None, true)?
            .is_some())
    }
    /// Checked in-place despawn fast path for closed subtrees with no replacements
    /// (e.g., `return_entity_pool`). Skips cloning the entire `EcsWorld` when no
    /// scene validator is active and surviving entities pass direct live validation.
    pub(crate) fn try_despawn_checked_in_place(
        &mut self,
        removed: &BTreeSet<String>,
    ) -> Result<bool, String> {
        let relationship_deletion = self.prepare_relationship_deletion(removed)?;
        let (present_codecs, present) = self.present_codecs_and_names();
        let live_names = self.registry.model.runtime_validation_components(&present);
        let Some(direct_codecs) = self.direct_live_codecs(&present_codecs, &present, &live_names)
        else {
            return Ok(false);
        };
        if self
            .validate_direct_live_filtered(&direct_codecs, |id| removed.contains(id), None, true)?
            .is_none()
        {
            return Ok(false);
        }
        self.check_surviving_references_in_place(removed, &present_codecs)?;
        for id in removed {
            self.record_entity_removed(id);
        }
        self.detach_hierarchy(removed.iter().cloned());
        self.record_despawn(removed);
        let mut touched_components: Vec<bevy_ecs::component::ComponentId> = Vec::new();
        for id in removed {
            if let Some((handle, entity)) = self.entities.lookup(id) {
                self.tick_dirty.record_despawned_handle(handle);
                for &comp_id in self.ecs.entity(entity).archetype().components() {
                    if !touched_components.contains(&comp_id) {
                        touched_components.push(comp_id);
                    }
                }
            }
            let meta = self.entities.remove(id).unwrap();
            self.ecs.despawn(meta.entity);
        }
        self.bump_topology_for_components(&touched_components);
        self.commit_relationship_deletion(relationship_deletion);
        self.mark_presentation_structure_change(removed.iter().cloned());
        Ok(true)
    }
    fn check_surviving_references_in_place(
        &self,
        removed: &BTreeSet<String>,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
    ) -> Result<(), String> {
        let ref_codecs: Vec<_> = present_codecs
            .iter()
            .copied()
            .filter(|(_, name, _)| self.registry.model.component_has_entity_references(name))
            .collect();
        if ref_codecs.is_empty() {
            return Ok(());
        }
        let mut arch_ranges: Vec<Option<(usize, usize)>> = vec![None; self.ecs.archetypes().len()];
        let mut arch_codecs = Vec::with_capacity(ref_codecs.len());
        let mut refs = Vec::new();
        for (owner, meta) in &self.entities {
            if removed.contains(owner) {
                continue;
            }
            let entity_ref = self.ecs.entity(meta.entity);
            let archetype = entity_ref.archetype();
            let (start, end) = *arch_ranges[archetype.id().index()].get_or_insert_with(|| {
                let s = arch_codecs.len();
                for (idx, &(comp_id, _, _)) in ref_codecs.iter().enumerate() {
                    if archetype.contains(comp_id) {
                        arch_codecs.push(idx);
                    }
                }
                (s, arch_codecs.len())
            });
            if start == end {
                continue;
            }
            refs.clear();
            let mut budget = 65536usize;
            for &idx in &arch_codecs[start..end] {
                let (_, name, binding) = ref_codecs[idx];
                if let Some(value) = (binding.encode_checked)(&self.ecs, meta.entity, name)? {
                    self.registry
                        .model
                        .component_entity_references_into(name, &value, &mut refs, &mut budget)
                        .map_err(|e| serde_json::to_string(&e).unwrap())?;
                }
            }
            for reference in &refs {
                if removed.contains(&reference.entity_id)
                    && !self
                        .registry
                        .model
                        .retain_entity_reference_on_delete(reference)
                {
                    return Err(format!(
                        "Surviving reference from {owner} component {} at {} to removed entity {}; repair explicitly in the batch",
                        reference.component, reference.pointer, reference.entity_id
                    ));
                }
            }
        }
        Ok(())
    }
    /// Despawn a complete subtree, returning IDs in stable order.
    pub fn despawn(&mut self, id: &str) -> Result<Vec<String>, String> {
        if !self.contains(id) {
            return Err("Unknown entity".into());
        }
        if !self.has_children(id) {
            let relationship_deletion = self.prepare_relationship_deletion_one(id)?;
            self.record_entity_removed(id);
            self.detach_hierarchy_one(id);
            self.record_despawn_one(id);
            let mut touched_components: Vec<bevy_ecs::component::ComponentId> = Vec::new();
            if let Some((handle, entity)) = self.entities.lookup(id) {
                self.tick_dirty.record_despawned_handle(handle);
                touched_components
                    .extend_from_slice(self.ecs.entity(entity).archetype().components());
            }
            let meta = self.entities.remove(id).unwrap();
            self.ecs.despawn(meta.entity);
            self.bump_topology_for_components(&touched_components);
            self.commit_relationship_deletion(relationship_deletion);
            let owned = id.to_owned();
            self.mark_presentation_structure_change([owned.clone()]);
            return Ok(vec![owned]);
        }
        let removed = self.subtree_ids(&BTreeSet::from([id.to_owned()]));
        let relationship_deletion = self.prepare_relationship_deletion(&removed)?;
        for id in &removed {
            self.record_entity_removed(id);
        }
        self.detach_hierarchy(removed.iter().cloned());
        self.record_despawn(&removed);
        let mut touched_components: Vec<bevy_ecs::component::ComponentId> = Vec::new();
        for id in &removed {
            if let Some((handle, entity)) = self.entities.lookup(id) {
                self.tick_dirty.record_despawned_handle(handle);
                for &comp_id in self.ecs.entity(entity).archetype().components() {
                    if !touched_components.contains(&comp_id) {
                        touched_components.push(comp_id);
                    }
                }
            }
            let meta = self.entities.remove(id).unwrap();
            self.ecs.despawn(meta.entity);
        }
        self.bump_topology_for_components(&touched_components);
        self.commit_relationship_deletion(relationship_deletion);
        // Presentation versions only cover live ids; the dirty set also keeps despawned ids.
        self.mark_presentation_structure_change(removed.iter().cloned());
        Ok(removed.into_iter().collect())
    }
    /// Reparent while retaining the local transform. Reject dangling references and cycles.
    pub fn set_parent(&mut self, id: &str, parent: Option<&str>) -> Result<(), String> {
        if !self.entities.contains_key(id) {
            return Err("Unknown entity".into());
        }
        let fast_valid = {
            let (present_codecs, present) = self.present_codecs_and_names();
            let live_names = self.registry.model.runtime_validation_components(&present);
            if let Some(direct_codecs) =
                self.direct_live_codecs(&present_codecs, &present, &live_names)
            {
                self.validate_direct_live_filtered(
                    &direct_codecs,
                    |_| false,
                    Some((id, parent)),
                    true,
                )?
                .is_some()
            } else {
                false
            }
        };
        if !fast_valid {
            let live_names = self.overlay_live_components(std::iter::empty());
            let (mut candidate, live) = self.project_untouched_entities(
                &BTreeSet::new(),
                &BTreeMap::new(),
                live_names.as_ref(),
            )?;
            candidate
                .entities
                .get_mut(id)
                .ok_or("Unknown entity")?
                .parent = parent.map(str::to_owned);
            let errors = if live.is_empty() {
                candidate.validate_with_registry(&self.registry.model)
            } else {
                candidate.validate_runtime_projection(&self.registry.model, &live)
            };
            if !errors.is_empty() {
                return Err(serde_json::to_string(&errors).unwrap());
            }
        }
        if self.parent(id) != parent {
            let handle = self.entities.handle(id);
            self.detach_hierarchy_one(id);
            self.entities.get_mut(id).unwrap().parent = parent.map(str::to_owned);
            // Reparenting does not add or remove any ECS component; preserve all cached
            // component order slices in `ArchetypeOrderIndex`.
            self.bump_topology_for_components(&[]);
            if let Some(handle) = handle {
                self.tick_dirty.record_structural_modified_handle(handle);
            }
            self.attach_hierarchy([id.to_owned()]);
            self.record_entity_change(id, change_tracking::ChangeKind::ParentChanged);
            self.invalidate_world_transform(id);
            // An away-and-back reparent in one tick also breaks pose continuity.
            self.mark_presentation_structure_change([id.to_owned()]);
        }
        Ok(())
    }
}
