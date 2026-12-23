//! Dense canonical-ID-ordered link storage with an O(1) transient `EntityHandle` side index.
//!
//! Serializes and deserializes identically to `BTreeMap<String, V>` so checkpoints and
//! `state_hash()` remain 100% bit-identical, while steady-state 2D physics ticks iterate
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
        Self {
            id: self.id.clone(),
            handle: None,
            value: self.value.clone(),
        }
    }
}

pub(crate) struct LinkMap<V> {
    entries: Vec<LinkEntry<V>>,
    by_handle: Vec<Option<u32>>,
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
                formatter.write_str("a map of entity IDs to 2D physics links")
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
