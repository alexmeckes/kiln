//! Dense canonical-ID-ordered link storage with an O(1) transient `EntityHandle` side index.
//!
//! Serializes and deserializes identically to `BTreeMap<String, V>` so checkpoints and
//! `state_hash()` remain 100% bit-identical, while steady-state physics ticks iterate
//! contiguous memory and resolve live entities via `EntityHandle` without B-tree pointer
//! chasing or string hashing.

use engine_core::EntityHandle;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{MapAccess, Visitor},
    ser::SerializeMap,
};
use std::{
    fmt,
    marker::PhantomData,
    ops::{Index, IndexMut},
};

pub(crate) struct LinkEntry<V> {
    pub(crate) id: String,
    pub(crate) handle: Option<EntityHandle>,
    pub(crate) value: V,
}

impl<V: Clone> Clone for LinkEntry<V> {
    fn clone(&self) -> Self {
        // Handles are local to a single EngineWorld instance and must never leak across clones.
        Self {
            id: self.id.clone(),
            handle: None,
            value: self.value.clone(),
        }
    }
}

pub(crate) struct LinkMap<V> {
    /// Kept in strict canonical ascending `id` order — identical to `BTreeMap<String, V>`.
    entries: Vec<LinkEntry<V>>,
    /// Transient dense index: `EntityHandle::index() -> Option<u32>` into `entries`.
    by_handle: Vec<Option<u32>>,
    /// True when `by_handle` matches `entries` and every entry's `handle` is up to date.
    handle_index_valid: bool,
}

impl<V> Default for LinkMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Clone> Clone for LinkMap<V> {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            by_handle: Vec::new(),
            handle_index_valid: false,
        }
    }
}

impl<V> LinkMap<V> {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            by_handle: Vec::new(),
            handle_index_valid: true,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub(crate) fn entries(&self) -> &[LinkEntry<V>] {
        &self.entries
    }

    #[inline]
    pub(crate) fn entries_mut(&mut self) -> &mut [LinkEntry<V>] {
        &mut self.entries
    }

    #[inline]
    pub(crate) fn get_index_mut(&mut self, idx: usize) -> &mut LinkEntry<V> {
        &mut self.entries[idx]
    }

    #[inline]
    pub(crate) fn position(&self, id: &str) -> Option<usize> {
        self.entries
            .binary_search_by(|entry| entry.id.as_str().cmp(id))
            .ok()
    }

    #[inline]
    pub(crate) fn is_handle_index_valid(&self) -> bool {
        self.handle_index_valid
    }

    #[inline]
    pub(crate) fn invalidate_handles(&mut self) {
        self.handle_index_valid = false;
    }

    /// Apply a freshly resolved handle slice parallel to `self.entries` and rebuild `by_handle`.
    pub(crate) fn apply_synced_handles(&mut self, handles: &[Option<EntityHandle>]) {
        debug_assert_eq!(handles.len(), self.entries.len());
        self.by_handle.clear();
        for (idx, (entry, &handle)) in self.entries.iter_mut().zip(handles).enumerate() {
            entry.handle = handle;
            if let Some(h) = handle {
                let slot = h.index();
                if self.by_handle.len() <= slot {
                    self.by_handle.resize(slot + 1, None);
                }
                self.by_handle[slot] = Some(idx as u32);
            }
        }
        self.handle_index_valid = true;
    }

    /// Find an entry by handle even while `by_handle` is temporarily dirty during a batch edit.
    pub(crate) fn get_by_handle_scan_mut(&mut self, handle: EntityHandle) -> Option<&mut V> {
        if self.handle_index_valid
            && let Some(&Some(idx)) = self.by_handle.get(handle.index())
        {
            let i = idx as usize;
            if self
                .entries
                .get(i)
                .is_some_and(|entry| entry.handle == Some(handle))
            {
                return Some(&mut self.entries[i].value);
            }
        }
        self.entries
            .iter_mut()
            .find(|entry| entry.handle == Some(handle))
            .map(|entry| &mut entry.value)
    }

    /// Resolve a dense entry index by `EntityHandle` in O(1) when the caller has already
    /// verified that no entity spawn/despawn/reparent/removal occurred since the handle
    /// index was synchronized (eliminating the per-entity UUID string comparison).
    #[inline]
    pub(crate) fn index_by_handle_trusted(&self, handle: EntityHandle) -> Option<usize> {
        if self.handle_index_valid
            && let Some(&Some(idx)) = self.by_handle.get(handle.index())
        {
            let i = idx as usize;
            if let Some(entry) = self.entries.get(i)
                && entry.handle == Some(handle)
            {
                return Some(i);
            }
        }
        None
    }

    /// Resolve a dense entry index by `EntityHandle` in O(1), verifying `id` for ABA safety
    /// against recycled entity slots, with a transparent binary-search fallback when cold.
    #[inline]
    pub(crate) fn index_by_handle_checked(&self, handle: EntityHandle, id: &str) -> Option<usize> {
        if self.handle_index_valid
            && let Some(&Some(idx)) = self.by_handle.get(handle.index())
        {
            let i = idx as usize;
            if let Some(entry) = self.entries.get(i)
                && entry.id == id
            {
                return Some(i);
            }
        }
        self.position(id)
    }

    #[inline]
    pub(crate) fn get_by_handle_checked(&self, handle: EntityHandle, id: &str) -> Option<&V> {
        self.index_by_handle_checked(handle, id)
            .map(|i| &self.entries[i].value)
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn get_by_handle_mut_checked(
        &mut self,
        handle: EntityHandle,
        id: &str,
    ) -> Option<&mut V> {
        let i = self.index_by_handle_checked(handle, id)?;
        Some(&mut self.entries[i].value)
    }

    #[inline]
    pub(crate) fn get(&self, id: &str) -> Option<&V> {
        self.position(id).map(|i| &self.entries[i].value)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut V> {
        let i = self.position(id)?;
        Some(&mut self.entries[i].value)
    }

    #[inline]
    pub(crate) fn contains_key(&self, id: &str) -> bool {
        self.position(id).is_some()
    }

    pub(crate) fn insert_with_handle(
        &mut self,
        id: String,
        handle: Option<EntityHandle>,
        value: V,
    ) -> Option<V> {
        // O(1) append fast path for canonical ascending bulk loads.
        if self.entries.last().is_none_or(|last| last.id < id) {
            let idx = self.entries.len();
            self.entries.push(LinkEntry { id, handle, value });
            if self.handle_index_valid {
                if let Some(h) = handle {
                    let slot = h.index();
                    if self.by_handle.len() <= slot {
                        self.by_handle.resize(slot + 1, None);
                    }
                    self.by_handle[slot] = Some(idx as u32);
                } else {
                    self.handle_index_valid = false;
                }
            }
            return None;
        }
        match self
            .entries
            .binary_search_by(|entry| entry.id.as_str().cmp(id.as_str()))
        {
            Ok(idx) => {
                let entry = &mut self.entries[idx];
                let old_handle = entry.handle;
                entry.handle = handle;
                let prev = std::mem::replace(&mut entry.value, value);
                if self.handle_index_valid && old_handle != handle {
                    self.handle_index_valid = false;
                }
                Some(prev)
            }
            Err(pos) => {
                self.entries.insert(pos, LinkEntry { id, handle, value });
                self.handle_index_valid = false;
                None
            }
        }
    }

    pub(crate) fn insert(&mut self, id: String, value: V) -> Option<V> {
        self.insert_with_handle(id, None, value)
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<V> {
        let idx = self.position(id)?;
        let removed = self.entries.remove(idx);
        self.handle_index_valid = false;
        Some(removed.value)
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = (&String, &V)> {
        self.entries.iter().map(|entry| (&entry.id, &entry.value))
    }

    #[inline]
    pub(crate) fn keys(&self) -> impl ExactSizeIterator<Item = &String> {
        self.entries.iter().map(|entry| &entry.id)
    }

    #[inline]
    pub(crate) fn values(&self) -> impl ExactSizeIterator<Item = &V> {
        self.entries.iter().map(|entry| &entry.value)
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn values_mut(&mut self) -> impl ExactSizeIterator<Item = &mut V> {
        self.entries.iter_mut().map(|entry| &mut entry.value)
    }
}

impl<V> Index<&str> for LinkMap<V> {
    type Output = V;

    #[inline]
    fn index(&self, id: &str) -> &Self::Output {
        self.get(id).expect("missing LinkMap entry")
    }
}

impl<V> Index<&String> for LinkMap<V> {
    type Output = V;

    #[inline]
    fn index(&self, id: &String) -> &Self::Output {
        self.get(id.as_str()).expect("missing LinkMap entry")
    }
}

impl<V> IndexMut<&str> for LinkMap<V> {
    #[inline]
    fn index_mut(&mut self, id: &str) -> &mut Self::Output {
        self.get_mut(id).expect("missing LinkMap entry")
    }
}

impl<V> IndexMut<&String> for LinkMap<V> {
    #[inline]
    fn index_mut(&mut self, id: &String) -> &mut Self::Output {
        self.get_mut(id.as_str()).expect("missing LinkMap entry")
    }
}

pub(crate) struct LinkMapIter<'a, V> {
    inner: std::slice::Iter<'a, LinkEntry<V>>,
}

impl<'a, V> Iterator for LinkMapIter<'a, V> {
    type Item = (&'a String, &'a V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|entry| (&entry.id, &entry.value))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<V> ExactSizeIterator for LinkMapIter<'_, V> {}

impl<'a, V> IntoIterator for &'a LinkMap<V> {
    type Item = (&'a String, &'a V);
    type IntoIter = LinkMapIter<'a, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        LinkMapIter {
            inner: self.entries.iter(),
        }
    }
}

pub(crate) struct LinkMapIterMut<'a, V> {
    inner: std::slice::IterMut<'a, LinkEntry<V>>,
}

impl<'a, V> Iterator for LinkMapIterMut<'a, V> {
    type Item = (&'a String, &'a mut V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|entry| (&entry.id, &mut entry.value))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<V> ExactSizeIterator for LinkMapIterMut<'_, V> {}

impl<'a, V> IntoIterator for &'a mut LinkMap<V> {
    type Item = (&'a String, &'a mut V);
    type IntoIter = LinkMapIterMut<'a, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        LinkMapIterMut {
            inner: self.entries.iter_mut(),
        }
    }
}

impl<V: Serialize> Serialize for LinkMap<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for entry in &self.entries {
            map.serialize_entry(&entry.id, &entry.value)?;
        }
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for LinkMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LinkMapVisitor<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for LinkMapVisitor<V> {
            type Value = LinkMap<V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of entity IDs to physics links")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<LinkEntry<V>> =
                    Vec::with_capacity(access.size_hint().unwrap_or(0));
                let mut sorted_unique = true;
                while let Some((id, value)) = access.next_entry::<String, V>()? {
                    if let Some(last) = entries.last()
                        && last.id >= id
                    {
                        sorted_unique = false;
                    }
                    entries.push(LinkEntry {
                        id,
                        handle: None,
                        value,
                    });
                }
                if !sorted_unique {
                    // Match BTreeMap<String, V>: sort ascending by key with last-key-wins on duplicates.
                    let mut indexed: Vec<(usize, LinkEntry<V>)> =
                        entries.into_iter().enumerate().collect();
                    indexed.sort_by(|(ia, a), (ib, b)| a.id.cmp(&b.id).then(ia.cmp(ib)));
                    entries = Vec::with_capacity(indexed.len());
                    for (_, entry) in indexed {
                        if let Some(last) = entries.last_mut()
                            && last.id == entry.id
                        {
                            *last = entry;
                        } else {
                            entries.push(entry);
                        }
                    }
                }
                let empty = entries.is_empty();
                Ok(LinkMap {
                    entries,
                    by_handle: Vec::new(),
                    handle_index_valid: empty,
                })
            }
        }

        deserializer.deserialize_map(LinkMapVisitor(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn link_map_matches_btreemap_serde_and_ordering() {
        let mut map = LinkMap::new();
        let mut oracle = BTreeMap::new();
        for (k, v) in [
            ("b", 2u32),
            ("a", 1u32),
            ("d", 4u32),
            ("c", 3u32),
            ("b", 20u32),
        ] {
            assert_eq!(map.insert(k.into(), v), oracle.insert(k.to_owned(), v));
        }
        assert_eq!(
            serde_json::to_string(&map).unwrap(),
            serde_json::to_string(&oracle).unwrap()
        );
        let roundtrip: LinkMap<u32> =
            serde_json::from_str(&serde_json::to_string(&oracle).unwrap()).unwrap();
        assert_eq!(
            roundtrip
                .iter()
                .map(|(k, v)| (k.as_str(), *v))
                .collect::<Vec<_>>(),
            oracle
                .iter()
                .map(|(k, v)| (k.as_str(), *v))
                .collect::<Vec<_>>()
        );
        assert_eq!(map.remove("c"), oracle.remove("c"));
        assert_eq!(
            serde_json::to_string(&map).unwrap(),
            serde_json::to_string(&oracle).unwrap()
        );
    }

    #[test]
    fn link_map_aba_slot_recycling_and_clone_isolation() {
        use crate::{COLLIDER, Collider as AuthorCollider, PhysicsPlugin, RIGID_BODY, RigidBody};
        use engine_core::{EngineBuilder, EntityBatch, InputState, Transform};
        use engine_model::{EntityDef, Scene};
        use serde_json::json;

        fn make_body(x: f32) -> EntityDef {
            EntityDef {
                label: "Body".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, 5.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(AuthorCollider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            }
        }

        const ID_A: &str = "99000000-0000-4000-8000-000000000001";
        const ID_B: &str = "99000000-0000-4000-8000-000000000002";
        const ID_C: &str = "99000000-0000-4000-8000-000000000003";
        let scene = Scene {
            schema_version: 1,
            id: "99000000-0000-4000-8000-000000000000".into(),
            label: "ABA slot recycle test".into(),
            entities: BTreeMap::from([
                (ID_A.into(), make_body(0.0)),
                (ID_B.into(), make_body(3.0)),
            ]),
        };

        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("test.recycle_handle")
                    .before("physics.step")
                    .writes(RIGID_BODY)
                    .writes(COLLIDER)
                    .writes("engine.transform3d@1"),
                |world, ctx| {
                    if ctx.tick == 5 {
                        world.apply_entity_batch(EntityBatch {
                            despawn: std::collections::BTreeSet::from([ID_A.into()]),
                            ..Default::default()
                        })?;
                        world.apply_entity_batch(EntityBatch {
                            spawn: BTreeMap::from([(ID_C.into(), make_body(-3.0))]),
                            ..Default::default()
                        })?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        engine.advance(5, InputState::default()).unwrap();
        let old_handle_a = engine.world().entity_handle(ID_A).unwrap();
        let old_handle_b = engine.world().entity_handle(ID_B).unwrap();

        // Tick 5 despawns ID_A and spawns ID_C, shifting both EntityHandle(0) (ID_A -> ID_B)
        // and EntityHandle(1) (ID_B -> ID_C) before physics.step reconciles.
        engine.advance(10, InputState::default()).unwrap();
        assert_eq!(
            engine.world().entity_handle(ID_B).unwrap(),
            old_handle_a,
            "expected handle slot 0 to rebind from ID_A to ID_B"
        );
        assert_eq!(
            engine.world().entity_handle(ID_C).unwrap(),
            old_handle_b,
            "expected handle slot 1 to rebind from ID_B to ID_C"
        );

        // Checkpoint/restore parity after in-place slot recycling.
        let cp = engine.checkpoint().unwrap();
        let hash_before = engine.state_hash().unwrap();
        engine.restore(cp.clone()).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_before);
        engine.advance(5, InputState::default()).unwrap();
        let hash_after = engine.state_hash().unwrap();
        engine.restore(cp).unwrap();
        engine.advance(5, InputState::default()).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_after);
    }
}
