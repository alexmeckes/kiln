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
pub(crate) struct Hierarchy {
    children: BTreeMap<String, BTreeSet<String>>,
    matrices: BTreeMap<String, Mat4>,
    active: BTreeMap<String, bool>,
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
    fn invalidate(&mut self, id: &str, matrix: bool, active: bool) {
        if matrix {
            self.matrices.remove(id);
        }
        if active {
            self.active.remove(id);
        }
        let Some(direct_children) = self.children.get(id) else {
            return;
        };
        let mut seen = BTreeSet::new();
        seen.insert(id);
        let mut pending: Vec<&str> = direct_children.iter().map(String::as_str).collect();
        while let Some(descendant) = pending.pop() {
            if !seen.insert(descendant) {
                continue;
            }
            if matrix {
                self.matrices.remove(descendant);
            }
            if active {
                self.active.remove(descendant);
            }
            if let Some(children) = self.children.get(descendant) {
                pending.extend(children.iter().map(String::as_str));
            }
        }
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
    pub(crate) fn rebuild_hierarchy(&mut self) {
        let cache = self.hierarchy.get_mut().unwrap();
        cache.children.clear();
        cache.matrices.clear();
        cache.active.clear();
        for (id, meta) in &self.entities {
            if let Some(parent) = &meta.parent {
                cache
                    .children
                    .entry(parent.clone())
                    .or_default()
                    .insert(id.clone());
            }
        }
        cache.stats.index_rebuilds = cache.stats.index_rebuilds.saturating_add(1);
    }
    /// Remove old edges before committed metadata is replaced. Callers only use
    /// this after every fallible preparation has succeeded.
    pub(crate) fn detach_hierarchy(&mut self, ids: impl IntoIterator<Item = String>) {
        let cache = self.hierarchy.get_mut().unwrap();
        for id in ids {
            if let Some(parent) = self.entities.get(&id).and_then(|meta| meta.parent.as_ref())
                && let Some(children) = cache.children.get_mut(parent)
            {
                children.remove(&id);
                if children.is_empty() {
                    cache.children.remove(parent);
                }
            }
            cache.matrices.remove(&id);
            cache.active.remove(&id);
        }
    }
    pub(crate) fn attach_hierarchy(&mut self, ids: impl IntoIterator<Item = String>) {
        let cache = self.hierarchy.get_mut().unwrap();
        let ids: BTreeSet<_> = ids.into_iter().collect();
        for id in &ids {
            if let Some(parent) = self.entities.get(id).and_then(|meta| meta.parent.as_ref()) {
                cache
                    .children
                    .entry(parent.clone())
                    .or_default()
                    .insert(id.clone());
            }
        }
        for id in cache.subtree(&ids) {
            cache.matrices.remove(&id);
            cache.active.remove(&id);
        }
    }
    pub(crate) fn invalidate_hierarchy_component<T: Component>(&mut self, id: &str) {
        let matrix = TypeId::of::<T>() == TypeId::of::<Transform>();
        let active = TypeId::of::<T>() == TypeId::of::<activation::Activation>();
        if matrix || active {
            self.hierarchy
                .get_mut()
                .unwrap()
                .invalidate(id, matrix, active);
        }
    }
    pub(crate) fn is_hierarchy_component<T: Component>() -> bool {
        TypeId::of::<T>() == TypeId::of::<Transform>()
            || TypeId::of::<T>() == TypeId::of::<activation::Activation>()
    }
    pub(crate) fn cached_world_matrix(&self, id: &str) -> Result<Mat4, String> {
        let mut cache = self.hierarchy.lock().unwrap();
        let mut chain = Vec::new();
        let mut current = id;
        let mut matrix;
        let mut seen = BTreeSet::new();
        loop {
            if let Some(value) = cache.matrices.get(current) {
                matrix = *value;
                break;
            }
            if !seen.insert(current) {
                return Err("Hierarchy cycle".into());
            }
            let meta = self.entities.get(current).ok_or("Unknown parent entity")?;
            chain.push((current, meta));
            match meta.parent.as_deref() {
                Some(parent) => current = parent,
                None => {
                    matrix = Mat4::IDENTITY;
                    break;
                }
            }
        }
        for (node, meta) in chain.into_iter().rev() {
            // Skip transformless nodes, preserving the original exact sequence
            // of matrix multiplications, including the initial identity multiply.
            if let Some(t) = self.ecs.get::<Transform>(meta.entity) {
                matrix *= Mat4::from_scale_rotation_translation(
                    Vec3::from_array(t.scale),
                    Quat::from_array(t.rotation),
                    Vec3::from_array(t.translation),
                );
            }
            // Nonfinite parents remain raw cache values: the old path checked
            // only the final matrix and reported the originally requested UUID.
            cache.matrices.insert(node.to_owned(), matrix);
            cache.stats.matrices_recomputed = cache.stats.matrices_recomputed.saturating_add(1);
        }
        if !matrix.is_finite() {
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        Ok(matrix)
    }
    pub(crate) fn cached_entity_active(&self, id: &str) -> bool {
        if !self.contains(id) {
            return false;
        }
        if !self
            .registry
            .components
            .contains_key(activation::ACTIVATION)
        {
            return true;
        }
        let mut cache = self.hierarchy.lock().unwrap();
        let mut chain = Vec::new();
        let mut current = Some(id);
        let mut active = true;
        let mut remaining = self.entities.len() + 1;
        while let Some(node) = current {
            if let Some(value) = cache.active.get(node) {
                active = *value;
                break;
            }
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            chain.push(node);
            current = self.parent(node);
        }
        for node in chain.into_iter().rev() {
            active = active
                && self
                    .get::<activation::Activation>(node)
                    .is_none_or(|a| a.enabled);
            cache.active.insert(node.to_owned(), active);
            cache.stats.activations_recomputed =
                cache.stats.activations_recomputed.saturating_add(1);
        }
        active
    }
}

pub(crate) fn new_hierarchy() -> Mutex<Hierarchy> {
    Mutex::new(Hierarchy::default())
}
