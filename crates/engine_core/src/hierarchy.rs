//! Derived hierarchy observations. No cache or counter is checkpoint authority.
use super::*;
use std::sync::Mutex;

/// Transient, saturating work counters for this world instance. Reads can fill
/// caches; counters and cached values are never serialized or copied on restore.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HierarchyStats {
    pub matrices_recomputed: u64,
    pub activations_recomputed: u64,
    pub index_rebuilds: u64,
}

#[derive(Default)]
struct HierarchyScratch {
    invalidate_seen: FastSet<Entity>,
    invalidate_pending: Vec<Entity>,
    walk_chain: Vec<Entity>,
    walk_seen: FastSet<Entity>,
}

#[derive(Default)]
pub(crate) struct Hierarchy {
    children: BTreeMap<String, BTreeSet<String>>,
    /// Derived parent-entity cache for O(1) hierarchy walks without UUID lookups:
    /// `Some(None)` = root, `Some(Some(parent))` = existing parent, absent = missing parent.
    pub(crate) parents: FastMap<Entity, Option<Entity>>,
    /// Derived entity-keyed children index for O(1), zero-UUID-lookup subtree invalidation.
    children_by_entity: FastMap<Entity, Vec<Entity>>,
    matrices: FastMap<Entity, Mat4>,
    active: FastMap<Entity, bool>,
    scratch: HierarchyScratch,
    stats: HierarchyStats,
}

impl Hierarchy {
    fn subtree(&self, roots: &BTreeSet<String>) -> BTreeSet<String> {
        let mut result = BTreeSet::new();
        let mut pending: Vec<_> = roots.iter().cloned().collect();
        while let Some(id) = pending.pop() {
            if result.insert(id.clone())
                && let Some(children) = self.children.get(&id)
            {
                pending.extend(children.iter().cloned());
            }
        }
        result
    }
    fn invalidate_for(&mut self, entity: Entity, matrix: bool, active: bool) {
        if self.children_by_entity.is_empty() && self.matrices.is_empty() && self.active.is_empty()
        {
            return;
        }
        if matrix && !self.matrices.is_empty() {
            self.matrices.remove(&entity);
        }
        if active && !self.active.is_empty() {
            self.active.remove(&entity);
        }
        if self.children_by_entity.is_empty() {
            return;
        }
        let Some(direct_children) = self.children_by_entity.get(&entity) else {
            return;
        };
        self.scratch.invalidate_seen.clear();
        self.scratch.invalidate_pending.clear();
        self.scratch.invalidate_seen.insert(entity);
        self.scratch
            .invalidate_pending
            .extend_from_slice(direct_children);
        while let Some(descendant) = self.scratch.invalidate_pending.pop() {
            if !self.scratch.invalidate_seen.insert(descendant) {
                continue;
            }
            if matrix {
                self.matrices.remove(&descendant);
            }
            if active {
                self.active.remove(&descendant);
            }
            if let Some(children) = self.children_by_entity.get(&descendant) {
                self.scratch.invalidate_pending.extend_from_slice(children);
            }
        }
    }
    #[inline]
    fn is_cache_empty(&self) -> bool {
        self.children.is_empty()
            && self.children_by_entity.is_empty()
            && self.matrices.is_empty()
            && self.active.is_empty()
    }
}

impl EngineWorld {
    pub fn hierarchy_stats(&self) -> HierarchyStats {
        self.hierarchy.lock().unwrap().stats
    }
    /// Immediate children in stable UUID order; an unknown entity has none.
    /// `parent` exposes the matching immediate parent observation.
    pub fn children(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.children_into(id, &mut out);
        out
    }
    /// Reusable-buffer variant of [`Self::children`], preserving `out`'s outer and
    /// inner `String` capacities across steady-state calls.
    pub fn children_into(&self, id: &str, out: &mut Vec<String>) {
        let cache = self.hierarchy.lock().unwrap();
        let Some(children) = cache.children.get(id) else {
            out.clear();
            return;
        };
        let mut written = 0usize;
        for child in children {
            if written < out.len() {
                let slot = &mut out[written];
                slot.clear();
                slot.push_str(child);
            } else {
                out.push(child.clone());
            }
            written += 1;
        }
        out.truncate(written);
    }
    pub(crate) fn subtree_ids(&self, roots: &BTreeSet<String>) -> BTreeSet<String> {
        self.hierarchy.lock().unwrap().subtree(roots)
    }
    pub(crate) fn has_children(&self, id: &str) -> bool {
        let cache = self.hierarchy.lock().unwrap();
        !cache.children.is_empty() && cache.children.contains_key(id)
    }
    /// O(1) check whether any entity in the world has a parent.
    pub(crate) fn has_any_parent(&self) -> bool {
        !self.hierarchy.lock().unwrap().children_by_entity.is_empty()
    }
    /// O(1) zero-UUID-lookup check whether `entity` has any children.
    pub(crate) fn entity_has_children(&self, entity: Entity) -> bool {
        let cache = self.hierarchy.lock().unwrap();
        !cache.children_by_entity.is_empty() && cache.children_by_entity.contains_key(&entity)
    }
    /// O(1) zero-UUID-lookup check whether the entity identified by `handle` has any children.
    pub fn has_children_by_handle(&self, handle: EntityHandle) -> bool {
        let Some(entity) = self.entities.ecs_by_handle(handle) else {
            return false;
        };
        self.entity_has_children(entity)
    }
    pub(crate) fn rebuild_hierarchy(&mut self) {
        let cache = self.hierarchy.get_mut().unwrap();
        cache.children.clear();
        cache.parents.clear();
        cache.children_by_entity.clear();
        cache.matrices.clear();
        cache.active.clear();
        cache.parents.reserve(self.entities.len());
        for (id, meta) in &self.entities {
            if let Some(parent) = &meta.parent {
                cache
                    .children
                    .entry(parent.clone())
                    .or_default()
                    .insert(id.to_owned());
                if let Some(parent_entity) = self.entities.ecs_entity(parent) {
                    cache.parents.insert(meta.entity, Some(parent_entity));
                    cache
                        .children_by_entity
                        .entry(parent_entity)
                        .or_default()
                        .push(meta.entity);
                }
            } else {
                cache.parents.insert(meta.entity, None);
            }
        }
        cache.stats.index_rebuilds = cache.stats.index_rebuilds.saturating_add(1);
    }
    /// Clear derived world-matrix and activation caches without rebuilding parent/child topology.
    pub(crate) fn clear_hierarchy_value_caches(&mut self) {
        let cache = self.hierarchy.get_mut().unwrap();
        cache.matrices.clear();
        cache.active.clear();
    }
    /// Remap entity-keyed hierarchy caches when `self.ecs` and `self.entities` are
    /// atomically swapped during `commit_entity_batch`, preserving warm entries and stats.
    pub(crate) fn remap_hierarchy_after_ecs_swap(
        &mut self,
        old_entities: &entity_table::EntityTable,
    ) {
        let cache = self.hierarchy.get_mut().unwrap();
        let old_matrices = std::mem::take(&mut cache.matrices);
        let old_active = std::mem::take(&mut cache.active);
        cache.parents.clear();
        cache.children_by_entity.clear();
        cache.parents.reserve(self.entities.len());
        if !old_matrices.is_empty() {
            cache.matrices.reserve(old_matrices.len());
        }
        if !old_active.is_empty() {
            cache.active.reserve(old_active.len());
        }
        for (id, meta) in &self.entities {
            if let Some(parent) = &meta.parent {
                if let Some(parent_entity) = self.entities.ecs_entity(parent) {
                    cache.parents.insert(meta.entity, Some(parent_entity));
                    cache
                        .children_by_entity
                        .entry(parent_entity)
                        .or_default()
                        .push(meta.entity);
                }
            } else {
                cache.parents.insert(meta.entity, None);
            }
            if let Some(old_meta) = old_entities.get(id) {
                if let Some(&matrix) = old_matrices.get(&old_meta.entity) {
                    cache.matrices.insert(meta.entity, matrix);
                }
                if let Some(&is_active) = old_active.get(&old_meta.entity) {
                    cache.active.insert(meta.entity, is_active);
                }
            }
        }
    }
    /// Remove old edges for a single entity without allocating a collection.
    pub(crate) fn detach_hierarchy_one(&mut self, id: &str) {
        let cache = self.hierarchy.get_mut().unwrap();
        if let Some(meta) = self.entities.get(id) {
            if let Some(parent) = meta.parent.as_ref() {
                if let Some(children) = cache.children.get_mut(parent) {
                    children.remove(id);
                    if children.is_empty() {
                        cache.children.remove(parent);
                    }
                }
                if let Some(parent_entity) = self.entities.ecs_entity(parent)
                    && let Some(kids) = cache.children_by_entity.get_mut(&parent_entity)
                {
                    if let Some(pos) = kids.iter().position(|&e| e == meta.entity) {
                        kids.swap_remove(pos);
                    }
                    if kids.is_empty() {
                        cache.children_by_entity.remove(&parent_entity);
                    }
                }
            }
            cache.parents.remove(&meta.entity);
            cache.matrices.remove(&meta.entity);
            cache.active.remove(&meta.entity);
        }
    }
    /// Remove old edges before committed metadata is replaced. Callers only use
    /// this after every fallible preparation has succeeded.
    pub(crate) fn detach_hierarchy(&mut self, ids: impl IntoIterator<Item = String>) {
        let cache = self.hierarchy.get_mut().unwrap();
        for id in ids {
            if let Some(meta) = self.entities.get(&id) {
                if let Some(parent) = meta.parent.as_ref() {
                    if let Some(children) = cache.children.get_mut(parent) {
                        children.remove(&id);
                        if children.is_empty() {
                            cache.children.remove(parent);
                        }
                    }
                    if let Some(parent_entity) = self.entities.ecs_entity(parent)
                        && let Some(kids) = cache.children_by_entity.get_mut(&parent_entity)
                    {
                        if let Some(pos) = kids.iter().position(|&e| e == meta.entity) {
                            kids.swap_remove(pos);
                        }
                        if kids.is_empty() {
                            cache.children_by_entity.remove(&parent_entity);
                        }
                    }
                }
                cache.parents.remove(&meta.entity);
                cache.matrices.remove(&meta.entity);
                cache.active.remove(&meta.entity);
            }
        }
    }
    pub(crate) fn attach_hierarchy(&mut self, ids: impl IntoIterator<Item = String>) {
        let cache = self.hierarchy.get_mut().unwrap();
        let ids: BTreeSet<_> = ids.into_iter().collect();
        for id in &ids {
            if let Some(meta) = self.entities.get(id) {
                if let Some(parent) = meta.parent.as_ref() {
                    cache
                        .children
                        .entry(parent.clone())
                        .or_default()
                        .insert(id.clone());
                    if let Some(parent_entity) = self.entities.ecs_entity(parent) {
                        cache.parents.insert(meta.entity, Some(parent_entity));
                        let kids = cache.children_by_entity.entry(parent_entity).or_default();
                        if !kids.contains(&meta.entity) {
                            kids.push(meta.entity);
                        }
                    } else {
                        cache.parents.remove(&meta.entity);
                    }
                } else {
                    cache.parents.insert(meta.entity, None);
                }
                if let Some(existing_children) = cache.children.get(id) {
                    for child_id in existing_children {
                        if let Some(child_entity) = self.entities.ecs_entity(child_id) {
                            cache.parents.insert(child_entity, Some(meta.entity));
                            let kids = cache.children_by_entity.entry(meta.entity).or_default();
                            if !kids.contains(&child_entity) {
                                kids.push(child_entity);
                            }
                        }
                    }
                }
            }
        }
        if cache.matrices.is_empty() && cache.active.is_empty() {
            return;
        }
        if cache.children.is_empty() {
            for id in &ids {
                if let Some(entity) = self.entities.ecs_entity(id) {
                    cache.matrices.remove(&entity);
                    cache.active.remove(&entity);
                }
            }
            return;
        }
        for id in cache.subtree(&ids) {
            if let Some(entity) = self.entities.ecs_entity(&id) {
                cache.matrices.remove(&entity);
                cache.active.remove(&entity);
            }
        }
    }
    #[inline]
    pub(crate) fn hierarchy_cache_is_empty(&mut self) -> bool {
        self.hierarchy.get_mut().unwrap().is_cache_empty()
    }
    pub(crate) fn invalidate_hierarchy_component_for<T: Component>(
        &mut self,
        _id: &str,
        entity: Entity,
    ) {
        let matrix = TypeId::of::<T>() == TypeId::of::<Transform>();
        let active = TypeId::of::<T>() == TypeId::of::<activation::Activation>();
        if matrix || active {
            self.hierarchy
                .get_mut()
                .unwrap()
                .invalidate_for(entity, matrix, active);
        }
    }
    #[inline]
    pub(crate) fn is_hierarchy_component<T: Component>() -> bool {
        TypeId::of::<T>() == TypeId::of::<Transform>()
            || TypeId::of::<T>() == TypeId::of::<activation::Activation>()
    }
    pub(crate) fn cached_world_matrix(&self, id: &str) -> Result<Mat4, String> {
        let entity = self
            .entities
            .ecs_entity(id)
            .ok_or("Unknown parent entity")?;
        self.cached_world_matrix_for(id, entity)
    }
    pub(crate) fn cached_world_matrix_for(
        &self,
        id: &str,
        start_entity: Entity,
    ) -> Result<Mat4, String> {
        let mut guard = self.hierarchy.lock().unwrap();
        let cache = &mut *guard;
        if let Some(&matrix) = cache.matrices.get(&start_entity) {
            if !matrix.is_finite() {
                return Err(format!("Entity {id} has a non-finite world matrix"));
            }
            return Ok(matrix);
        }
        let mut stack_chain = [Entity::PLACEHOLDER; 16];
        let mut stack_len = 0usize;
        let mut used_heap = false;
        let mut used_seen = false;
        let mut current = start_entity;
        let matrix = loop {
            if let Some(&value) = cache.matrices.get(&current) {
                break value;
            }
            let duplicate = if used_seen {
                !cache.scratch.walk_seen.insert(current)
            } else {
                stack_chain[..stack_len].contains(&current)
            };
            if duplicate {
                return Err("Hierarchy cycle".into());
            }
            if used_heap {
                cache.scratch.walk_chain.push(current);
            } else if stack_len < stack_chain.len() {
                stack_chain[stack_len] = current;
                stack_len += 1;
                if stack_len == stack_chain.len() {
                    cache.scratch.walk_seen.clear();
                    cache.scratch.walk_seen.extend(stack_chain.iter().copied());
                    used_seen = true;
                }
            } else {
                cache.scratch.walk_chain.clear();
                cache.scratch.walk_chain.extend_from_slice(&stack_chain);
                cache.scratch.walk_chain.push(current);
                used_heap = true;
            }
            match cache.parents.get(&current) {
                Some(Some(parent)) => current = *parent,
                Some(None) => break Mat4::IDENTITY,
                None => return Err("Unknown parent entity".into()),
            }
        };
        let mut matrix = matrix;
        let chain_slice: &[Entity] = if used_heap {
            &cache.scratch.walk_chain
        } else {
            &stack_chain[..stack_len]
        };
        for &node in chain_slice.iter().rev() {
            // Skip transformless nodes, preserving the original exact sequence
            // of matrix multiplications, including the initial identity multiply.
            if let Some(t) = self.ecs.get::<Transform>(node) {
                matrix *= Mat4::from_scale_rotation_translation(
                    Vec3::from_array(t.scale),
                    Quat::from_array(t.rotation),
                    Vec3::from_array(t.translation),
                );
            }
            // Nonfinite parents remain raw cache values: the old path checked
            // only the final matrix and reported the originally requested UUID.
            cache.matrices.insert(node, matrix);
            cache.stats.matrices_recomputed = cache.stats.matrices_recomputed.saturating_add(1);
        }
        if !matrix.is_finite() {
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        Ok(matrix)
    }
    pub(crate) fn cached_entity_active(&self, id: &str) -> bool {
        let Some(entity) = self.entities.ecs_entity(id) else {
            return false;
        };
        if !self
            .registry
            .components
            .contains_key(activation::ACTIVATION)
        {
            return true;
        }
        let mut guard = self.hierarchy.lock().unwrap();
        let cache = &mut *guard;
        if let Some(&active) = cache.active.get(&entity) {
            return active;
        }
        let mut stack_chain = [Entity::PLACEHOLDER; 16];
        let mut stack_len = 0usize;
        let mut used_heap = false;
        let mut current = Some(entity);
        let mut active = true;
        let mut remaining = self.entities.len() + 1;
        while let Some(node) = current {
            if let Some(&value) = cache.active.get(&node) {
                active = value;
                break;
            }
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            if used_heap {
                cache.scratch.walk_chain.push(node);
            } else if stack_len < stack_chain.len() {
                stack_chain[stack_len] = node;
                stack_len += 1;
            } else {
                cache.scratch.walk_chain.clear();
                cache.scratch.walk_chain.extend_from_slice(&stack_chain);
                cache.scratch.walk_chain.push(node);
                used_heap = true;
            }
            current = cache.parents.get(&node).copied().flatten();
        }
        let chain_slice: &[Entity] = if used_heap {
            &cache.scratch.walk_chain
        } else {
            &stack_chain[..stack_len]
        };
        for &node in chain_slice.iter().rev() {
            active = active
                && self
                    .ecs
                    .get::<activation::Activation>(node)
                    .is_none_or(|a| a.enabled);
            cache.active.insert(node, active);
            cache.stats.activations_recomputed =
                cache.stats.activations_recomputed.saturating_add(1);
        }
        active
    }

    #[cfg(test)]
    pub(crate) fn hierarchy_scratch_metrics(
        &self,
    ) -> ((*const Entity, usize), usize, (*const Entity, usize), usize) {
        let cache = self.hierarchy.lock().unwrap();
        (
            (
                cache.scratch.invalidate_pending.as_ptr(),
                cache.scratch.invalidate_pending.capacity(),
            ),
            cache.scratch.invalidate_seen.capacity(),
            (
                cache.scratch.walk_chain.as_ptr(),
                cache.scratch.walk_chain.capacity(),
            ),
            cache.scratch.walk_seen.capacity(),
        )
    }
}

pub(crate) fn new_hierarchy() -> Mutex<Hierarchy> {
    Mutex::new(Hierarchy::default())
}
