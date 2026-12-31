//! Compact `Copy` handle interning and deterministic fast hashing for renderer-local caches.
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};

/// Deterministic fast hasher (FxHash-style) for renderer-local lookup tables.
#[derive(Default)]
pub(super) struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        const K: u64 = 0x517cc1b727220a95;
        let mut hash = self.0;
        while bytes.len() >= 8 {
            let word = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let word = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
            bytes = &bytes[4..];
        }
        for &byte in bytes {
            hash = (hash.rotate_left(5) ^ u64::from(byte)).wrapping_mul(K);
        }
        self.0 = hash;
    }
    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(value)).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.0 = (self.0.rotate_left(5) ^ (value as u64)).wrapping_mul(0x517cc1b727220a95);
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct FastBuildHasher;

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;
    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastHasher(0)
    }
}

pub(crate) type FastMap<K, V> = std::collections::HashMap<K, V, FastBuildHasher>;
pub(crate) type FastSet<K> = std::collections::HashSet<K, FastBuildHasher>;

pub(super) trait Handle: Copy + Eq + Ord {
    fn from_index(index: usize) -> Self;
    fn index(self) -> usize;
}

macro_rules! define_handle {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(crate) struct $name(pub u32);
        impl Handle for $name {
            #[inline]
            fn from_index(index: usize) -> Self {
                Self(u32::try_from(index).expect("interned asset handle overflow"))
            }
            #[inline]
            fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

define_handle!(TextureId);
define_handle!(MeshId);
define_handle!(ProgramId);
define_handle!(ViewTextureId);
define_handle!(TerrainId);
define_handle!(ProceduralId);
define_handle!(MaterialId);

/// Variant order matches lexicographical string order ("capsule" < "cylinder" < "ring").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum CurvedKind {
    Capsule = 0,
    Cylinder = 1,
    Ring = 2,
}

impl CurvedKind {
    #[inline]
    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "capsule" => Some(Self::Capsule),
            "cylinder" => Some(Self::Cylinder),
            "ring" => Some(Self::Ring),
            _ => None,
        }
    }
}

/// String-keyed map with stable `Copy` integer handles for O(1) hot-path indexing
/// and zero-allocation lookups/keys while preserving deterministic `BTreeMap` iteration.
pub(super) struct AssetMap<K, V> {
    index: BTreeMap<String, K>,
    slots: Vec<Option<(String, V)>>,
    free: Vec<u32>,
    len: usize,
}

impl<K, V> Default for AssetMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> AssetMap<K, V> {
    pub fn new() -> Self {
        Self {
            index: BTreeMap::new(),
            slots: Vec::new(),
            free: Vec::new(),
            len: 0,
        }
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }
    pub fn clear(&mut self) {
        self.index.clear();
        self.slots.clear();
        self.free.clear();
        self.len = 0;
    }
}

impl<K: Handle, V> AssetMap<K, V> {
    pub fn insert(&mut self, key: String, value: V) -> K {
        self.insert_replace(key, value).0
    }
    pub fn insert_replace(&mut self, key: String, value: V) -> (K, Option<V>) {
        if let Some(&id) = self.index.get(&key) {
            let prev = self.slots[id.index()].replace((key, value)).map(|(_, v)| v);
            return (id, prev);
        }
        let id = if let Some(slot) = self.free.pop() {
            let id = K::from_index(slot as usize);
            self.slots[id.index()] = Some((key.clone(), value));
            id
        } else {
            let id = K::from_index(self.slots.len());
            self.slots.push(Some((key.clone(), value)));
            id
        };
        self.index.insert(key, id);
        self.len += 1;
        (id, None)
    }
    pub fn remove(&mut self, key: &str) -> Option<V> {
        let id = self.index.remove(key)?;
        self.len -= 1;
        let value = self.slots[id.index()].take().map(|(_, value)| value);
        if self.len == 0 {
            self.slots.clear();
            self.free.clear();
        } else {
            self.free.push(id.index() as u32);
        }
        value
    }
    pub fn retain(&mut self, mut predicate: impl FnMut(&String, &mut V) -> bool) {
        let slots = &mut self.slots;
        let free = &mut self.free;
        let len = &mut self.len;
        self.index.retain(|key, id| {
            let slot = &mut slots[id.index()];
            let keep = slot
                .as_mut()
                .is_some_and(|(_, value)| predicate(key, value));
            if !keep {
                *slot = None;
                free.push(id.index() as u32);
                *len -= 1;
            }
            keep
        });
        if self.len == 0 {
            self.slots.clear();
            self.free.clear();
        }
    }
    #[inline]
    pub fn get_id(&self, key: &str) -> Option<K> {
        self.index.get(key).copied()
    }
    #[inline]
    pub fn get(&self, key: &str) -> Option<&V> {
        let id = *self.index.get(key)?;
        self.slots[id.index()].as_ref().map(|(_, value)| value)
    }
    #[inline]
    pub fn get_with_id(&self, key: &str) -> Option<(K, &V)> {
        let id = *self.index.get(key)?;
        self.slots[id.index()]
            .as_ref()
            .map(|(_, value)| (id, value))
    }
    #[inline]
    pub fn by_id(&self, id: K) -> &V {
        &self.slots[id.index()]
            .as_ref()
            .expect("interned asset handle is live")
            .1
    }
    #[inline]
    pub fn by_id_mut(&mut self, id: K) -> &mut V {
        &mut self.slots[id.index()]
            .as_mut()
            .expect("interned asset handle is live")
            .1
    }
    #[inline]
    pub fn key_of(&self, id: K) -> &str {
        &self.slots[id.index()]
            .as_ref()
            .expect("interned asset handle is live")
            .0
    }
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.index
            .values()
            .map(|&id| &self.slots[id.index()].as_ref().unwrap().1)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.index
            .iter()
            .map(|(key, &id)| (key, &self.slots[id.index()].as_ref().unwrap().1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_map_preserves_handles_and_sorted_iteration() {
        let mut map: AssetMap<TextureId, u32> = AssetMap::new();
        let b = map.insert("b".into(), 2);
        let a = map.insert("a".into(), 1);
        let c = map.insert("c".into(), 3);
        assert_eq!(map.get_id("a"), Some(a));
        assert_eq!(map.by_id(b), &2);
        assert_eq!(map.key_of(a), "a");
        assert_eq!(map.insert("a".into(), 10), a);
        assert_eq!(map.len(), 3);
        assert_eq!(map.by_id(a), &10);
        let ordered: Vec<_> = map.iter().map(|(k, &v)| (k.as_str(), v)).collect();
        assert_eq!(ordered, vec![("a", 10), ("b", 2), ("c", 3)]);
        assert_eq!(map.remove("b"), Some(2));
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("b"), None);
        assert_eq!(map.by_id(c), &3);
        map.retain(|k, _| k == "c");
        assert_eq!(map.len(), 1);
        assert_eq!(map.by_id(c), &3);
        map.clear();
        assert!(map.is_empty());
    }

    #[test]
    fn asset_map_reuses_freed_slots_without_tombstone_growth() {
        let mut map: AssetMap<TextureId, u32> = AssetMap::new();
        let keep = map.insert("keep".into(), 0);
        for round in 0..32u32 {
            let key = format!("temp-{round}");
            let id = map.insert(key.clone(), round);
            assert!(id.index() <= 1, "freed slot should be reused");
            assert_eq!(map.remove(&key), Some(round));
        }
        assert_eq!(map.len(), 1);
        assert_eq!(map.slots.len(), 2);
        assert_eq!(map.by_id(keep), &0);
        map.retain(|_, _| false);
        assert!(map.is_empty());
        assert!(map.slots.is_empty());
        assert!(map.free.is_empty());
    }

    #[test]
    fn curved_kind_ordering_matches_string_order() {
        assert!(CurvedKind::Capsule < CurvedKind::Cylinder);
        assert!(CurvedKind::Cylinder < CurvedKind::Ring);
        assert_eq!(CurvedKind::parse("capsule"), Some(CurvedKind::Capsule));
        assert_eq!(CurvedKind::parse("cylinder"), Some(CurvedKind::Cylinder));
        assert_eq!(CurvedKind::parse("ring"), Some(CurvedKind::Ring));
        assert_eq!(CurvedKind::parse("box"), None);
    }
}
