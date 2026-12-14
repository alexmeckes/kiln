//! Derived hierarchy observations. No cache or counter is checkpoint authority.
use super::*;
use std::collections::{HashMap, HashSet};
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
pub(crate) struct Hierarchy {
    children: BTreeMap<String, BTreeSet<String>>,
    /// Derived parent-entity cache for O(1) hierarchy walks without UUID lookups:
    /// `Some(None)` = root, `Some(Some(parent))` = existing parent, absent = missing parent.
    parents: HashMap<Entity, Option<Entity>>,
    matrices: HashMap<Entity, Mat4>,
    active: HashMap<Entity, bool>,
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
    fn invalidate_for(
        &mut self,
        entities: &BTreeMap<String, EntityMeta>,
        id: &str,
        entity: Entity,
        matrix: bool,
        active: bool,
    ) {
        if self.children.is_empty() && self.matrices.is_empty() && self.active.is_empty() {
            return;
        }
        if matrix && !self.matrices.is_empty() {
            self.matrices.remove(&entity);
        }
        if active && !self.active.is_empty() {
            self.active.remove(&entity);
        }
        if self.children.is_empty() {
            return;
        }
        let Some(direct_children) = self.children.get(id) else {
            return;
        };
        let mut seen = HashSet::new();
        seen.insert(id);
        let mut pending: Vec<&str> = direct_children.iter().map(String::as_str).collect();
        while let Some(descendant) = pending.pop() {
            if !seen.insert(descendant) {
                continue;
            }
            if let Some(meta) = entities.get(descendant) {
                if matrix {
                    self.matrices.remove(&meta.entity);
                }
                if active {
                    self.active.remove(&meta.entity);
                }
            }
            if let Some(children) = self.children.get(descendant) {
                pending.extend(children.iter().map(String::as_str));
            }
        }
    }
    #[inline]
    fn is_cache_empty(&self) -> bool {
        self.children.is_empty() && self.matrices.is_empty() && self.active.is_empty()
    }
}

impl EngineWorld {
    pub fn hierarchy_stats(&self) -> HierarchyStats {
        self.hierarchy.lock().unwrap().stats
    }
    /// Immediate children in stable UUID order; an unknown entity has none.
    /// `parent` exposes the matching immediate parent observation.
    pub fn children(&self, id: &str) -> Vec<String> {
        self.hierarchy
            .lock()
            .unwrap()
            .children
            .get(id)
            .map(|children| children.iter().cloned().collect())
            .unwrap_or_default()
    }
    pub(crate) fn subtree_ids(&self, roots: &BTreeSet<String>) -> BTreeSet<String> {
        self.hierarchy.lock().unwrap().subtree(roots)
    }
    pub(crate) fn has_children(&self, id: &str) -> bool {
        let cache = self.hierarchy.lock().unwrap();
        !cache.children.is_empty() && cache.children.contains_key(id)
    }
    pub(crate) fn rebuild_hierarchy(&mut self) {
        let cache = self.hierarchy.get_mut().unwrap();
        cache.children.clear();
        cache.parents.clear();
        cache.matrices.clear();
        cache.active.clear();
        cache.parents.reserve(self.entities.len());
        for (id, meta) in &self.entities {
            if let Some(parent) = &meta.parent {
                cache
                    .children
                    .entry(parent.clone())
                    .or_default()
                    .insert(id.clone());
                if let Some(parent_meta) = self.entities.get(parent) {
                    cache.parents.insert(meta.entity, Some(parent_meta.entity));
                }
            } else {
                cache.parents.insert(meta.entity, None);
            }
        }
        cache.stats.index_rebuilds = cache.stats.index_rebuilds.saturating_add(1);
    }
    /// Remap entity-keyed hierarchy caches when `self.ecs` and `self.entities` are
    /// atomically swapped during `commit_entity_batch`, preserving warm entries and stats.
    pub(crate) fn remap_hierarchy_after_ecs_swap(
        &mut self,
        old_entities: &BTreeMap<String, EntityMeta>,
    ) {
        let cache = self.hierarchy.get_mut().unwrap();
        let old_matrices = std::mem::take(&mut cache.matrices);
        let old_active = std::mem::take(&mut cache.active);
        cache.parents.clear();
        cache.parents.reserve(self.entities.len());
        if !old_matrices.is_empty() {
            cache.matrices.reserve(old_matrices.len());
        }
        if !old_active.is_empty() {
            cache.active.reserve(old_active.len());
        }
        for (id, meta) in &self.entities {
            if let Some(parent) = &meta.parent {
                if let Some(parent_meta) = self.entities.get(parent) {
                    cache.parents.insert(meta.entity, Some(parent_meta.entity));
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
            if let Some(parent) = meta.parent.as_ref()
                && let Some(children) = cache.children.get_mut(parent)
            {
                children.remove(id);
                if children.is_empty() {
                    cache.children.remove(parent);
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
                if let Some(parent) = meta.parent.as_ref()
                    && let Some(children) = cache.children.get_mut(parent)
                {
                    children.remove(&id);
                    if children.is_empty() {
                        cache.children.remove(parent);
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
                    if let Some(parent_meta) = self.entities.get(parent) {
                        cache.parents.insert(meta.entity, Some(parent_meta.entity));
                    } else {
                        cache.parents.remove(&meta.entity);
                    }
                } else {
                    cache.parents.insert(meta.entity, None);
                }
            }
        }
        if cache.matrices.is_empty() && cache.active.is_empty() {
            return;
        }
        if cache.children.is_empty() {
            for id in &ids {
                if let Some(meta) = self.entities.get(id) {
                    cache.matrices.remove(&meta.entity);
                    cache.active.remove(&meta.entity);
                }
            }
            return;
        }
        for id in cache.subtree(&ids) {
            if let Some(meta) = self.entities.get(&id) {
                cache.matrices.remove(&meta.entity);
                cache.active.remove(&meta.entity);
            }
        }
    }
    #[inline]
    pub(crate) fn hierarchy_cache_is_empty(&mut self) -> bool {
        self.hierarchy.get_mut().unwrap().is_cache_empty()
    }
    pub(crate) fn invalidate_hierarchy_component_for<T: Component>(
        &mut self,
        id: &str,
        entity: Entity,
    ) {
        let matrix = TypeId::of::<T>() == TypeId::of::<Transform>();
        let active = TypeId::of::<T>() == TypeId::of::<activation::Activation>();
        if matrix || active {
            self.hierarchy.get_mut().unwrap().invalidate_for(
                &self.entities,
                id,
                entity,
                matrix,
                active,
            );
        }
    }
    #[inline]
    pub(crate) fn is_hierarchy_component<T: Component>() -> bool {
        TypeId::of::<T>() == TypeId::of::<Transform>()
            || TypeId::of::<T>() == TypeId::of::<activation::Activation>()
    }
    pub(crate) fn cached_world_matrix(&self, id: &str) -> Result<Mat4, String> {
        let entity = self.entities.get(id).ok_or("Unknown parent entity")?.entity;
        self.cached_world_matrix_for(id, entity)
    }
    pub(crate) fn cached_world_matrix_for(
        &self,
        id: &str,
        start_entity: Entity,
    ) -> Result<Mat4, String> {
        let mut cache = self.hierarchy.lock().unwrap();
        if let Some(&matrix) = cache.matrices.get(&start_entity) {
            if !matrix.is_finite() {
                return Err(format!("Entity {id} has a non-finite world matrix"));
            }
            return Ok(matrix);
        }
        let mut stack_chain = [Entity::PLACEHOLDER; 16];
        let mut stack_len = 0usize;
        let mut heap_chain: Option<Vec<Entity>> = None;
        let mut seen: Option<HashSet<Entity>> = None;
        let mut current = start_entity;
        let matrix = loop {
            if let Some(&value) = cache.matrices.get(&current) {
                break value;
            }
            let duplicate = if let Some(set) = seen.as_mut() {
                !set.insert(current)
            } else {
                stack_chain[..stack_len].contains(&current)
            };
            if duplicate {
                return Err("Hierarchy cycle".into());
            }
            if let Some(chain) = heap_chain.as_mut() {
                chain.push(current);
            } else if stack_len < stack_chain.len() {
                stack_chain[stack_len] = current;
                stack_len += 1;
                if stack_len == stack_chain.len() {
                    seen = Some(stack_chain.iter().copied().collect());
                }
            } else {
                let mut chain = Vec::with_capacity(32);
                chain.extend_from_slice(&stack_chain);
                chain.push(current);
                heap_chain = Some(chain);
            }
            match cache.parents.get(&current) {
                Some(Some(parent)) => current = *parent,
                Some(None) => break Mat4::IDENTITY,
                None => return Err("Unknown parent entity".into()),
            }
        };
        let mut matrix = matrix;
        let chain_slice: &[Entity] = match heap_chain.as_deref() {
            Some(chain) => chain,
            None => &stack_chain[..stack_len],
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
        let Some(meta) = self.entities.get(id) else {
            return false;
        };
        if !self
            .registry
            .components
            .contains_key(activation::ACTIVATION)
        {
            return true;
        }
        let mut cache = self.hierarchy.lock().unwrap();
        if let Some(&active) = cache.active.get(&meta.entity) {
            return active;
        }
        let mut stack_chain = [Entity::PLACEHOLDER; 16];
        let mut stack_len = 0usize;
        let mut heap_chain: Option<Vec<Entity>> = None;
        let mut current = Some(meta.entity);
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
            if let Some(chain) = heap_chain.as_mut() {
                chain.push(node);
            } else if stack_len < stack_chain.len() {
                stack_chain[stack_len] = node;
                stack_len += 1;
            } else {
                let mut chain = Vec::with_capacity(32);
                chain.extend_from_slice(&stack_chain);
                chain.push(node);
                heap_chain = Some(chain);
            }
            current = cache.parents.get(&node).copied().flatten();
        }
        let chain_slice: &[Entity] = match heap_chain.as_deref() {
            Some(chain) => chain,
            None => &stack_chain[..stack_len],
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
}

pub(crate) fn new_hierarchy() -> Mutex<Hierarchy> {
    Mutex::new(Hierarchy::default())
}
