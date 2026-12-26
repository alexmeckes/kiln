//! Compact `Copy` [`EntityHandle`] and dense canonical-UUID-sorted entity table.
//!
//! `EntityTable` replaces `BTreeMap<String, EntityMeta>` + `FastMap<String, Entity>` on
//! `EngineWorld`:
//! - Point lookups parse canonical lowercase hyphenated UUIDs into a 128-bit integer and
//!   probe a `u128`-keyed hash table with zero heap allocations, falling back transparently
//!   to a string-keyed map for non-UUID custom IDs.
//! - Ordered iteration traverses contiguous slices (`sorted_handles` / `sorted_ecs`) in
//!   strict canonical ascending string order without B-tree pointer chasing.
//! - `u128` big-endian order is mathematically identical to canonical lowercase hyphenated
//!   UUID string order (`'0'..'9' < 'a'..'f'`, fixed hyphen positions 8, 13, 18, 23).

use crate::{Entity, EntityMeta, FastMap, FastStrBuildHasher};
use std::{ops::Index, sync::Arc};

/// Compact `Copy` dense handle into an [`EngineWorld`](crate::EngineWorld)'s live entity table.
///
/// Handles enable O(1) slice-indexed component and metadata access without string parsing or
/// hashing. They are ephemeral runtime indices local to a single world instance and never
/// appear in checkpoints, snapshots, or `state_hash()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityHandle(pub(crate) u32);

impl EntityHandle {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Parse a canonical lowercase hyphenated UUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`)
/// directly into a big-endian `u128` without allocation.
///
/// Returns `Some(val)` if and only if `engine_model::is_canonical_uuid(s)` is `true`.
/// For any two canonical UUIDs `a` and `b`, `parse_canonical_uuid(a).cmp(&parse_canonical_uuid(b))`
/// is identical to `a.cmp(b)`.
#[inline]
pub(crate) fn parse_canonical_uuid(s: &str) -> Option<u128> {
    let b = s.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    #[inline]
    fn nibble(c: u8) -> Option<u128> {
        match c {
            b'0'..=b'9' => Some((c - b'0') as u128),
            b'a'..=b'f' => Some((c - b'a' + 10) as u128),
            _ => None,
        }
    }
    let mut val = 0u128;
    let mut i = 0usize;
    while i < 36 {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            i += 1;
            continue;
        }
        val = (val << 4) | nibble(b[i])?;
        i += 1;
    }
    Some(val)
}

pub(crate) struct EntitySlot {
    pub(crate) id: Arc<str>,
    #[cfg(test)]
    pub(crate) uuid: Option<u128>,
    pub(crate) meta: EntityMeta,
}

#[derive(Default)]
pub(crate) struct EntityTable {
    slots: Vec<Option<EntitySlot>>,
    free_slots: Vec<u32>,
    /// Live handles maintained in strict ascending canonical ID string order.
    sorted_handles: Vec<EntityHandle>,
    /// Contiguous `bevy_ecs::Entity` array strictly parallel to `sorted_handles`.
    sorted_ecs: Vec<Entity>,
    /// Parallel big-endian `u128` keys when `!has_custom_ids` (empty when `has_custom_ids`).
    sorted_uuids: Vec<u128>,
    /// True once any non-canonical-UUID ID has been inserted into this table.
    has_custom_ids: bool,
    /// O(1) lookup for canonical UUIDs (`u128` -> `(EntityHandle, Entity)`).
    uuid_index: FastMap<u128, (EntityHandle, Entity)>,
    /// Fallback O(1) lookup for non-UUID custom IDs (empty in canonical worlds).
    custom_index: FastMap<Arc<str>, (EntityHandle, Entity)>,
}

impl EntityTable {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: Vec::with_capacity(capacity),
            free_slots: Vec::new(),
            sorted_handles: Vec::with_capacity(capacity),
            sorted_ecs: Vec::with_capacity(capacity),
            sorted_uuids: Vec::with_capacity(capacity),
            has_custom_ids: false,
            uuid_index: FastMap::with_capacity_and_hasher(capacity, FastStrBuildHasher),
            custom_index: FastMap::default(),
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.sorted_handles.len()
    }

    #[inline]
    pub(crate) fn slot_capacity(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub(crate) fn has_custom_ids(&self) -> bool {
        self.has_custom_ids
    }

    #[inline]
    pub(crate) fn ordered_handles(&self) -> &[EntityHandle] {
        &self.sorted_handles
    }

    #[inline]
    pub(crate) fn ordered_ecs(&self) -> &[Entity] {
        &self.sorted_ecs
    }

    #[inline]
    pub(crate) fn lookup(&self, id: &str) -> Option<(EntityHandle, Entity)> {
        if let Some(u) = parse_canonical_uuid(id) {
            self.uuid_index.get(&u).copied()
        } else if self.has_custom_ids {
            self.custom_index.get(id).copied()
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn handle(&self, id: &str) -> Option<EntityHandle> {
        self.lookup(id).map(|(h, _)| h)
    }

    #[inline]
    pub(crate) fn ecs_entity(&self, id: &str) -> Option<Entity> {
        self.lookup(id).map(|(_, e)| e)
    }

    #[inline]
    pub(crate) fn contains_key(&self, id: &str) -> bool {
        self.lookup(id).is_some()
    }

    #[inline]
    pub(crate) fn contains_handle(&self, handle: EntityHandle) -> bool {
        self.slots.get(handle.index()).is_some_and(Option::is_some)
    }

    #[inline]
    pub(crate) fn slot(&self, handle: EntityHandle) -> Option<&EntitySlot> {
        self.slots.get(handle.index())?.as_ref()
    }

    #[inline]
    fn slot_unchecked(&self, handle: EntityHandle) -> &EntitySlot {
        self.slots[handle.index()]
            .as_ref()
            .expect("live EntityHandle points to occupied slot")
    }

    #[inline]
    pub(crate) fn get(&self, id: &str) -> Option<&EntityMeta> {
        let handle = self.handle(id)?;
        Some(&self.slot_unchecked(handle).meta)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut EntityMeta> {
        let handle = self.handle(id)?;
        Some(&mut self.slots[handle.index()].as_mut().unwrap().meta)
    }

    #[inline]
    pub(crate) fn get_key_value(&self, id: &str) -> Option<(&str, &EntityMeta)> {
        let handle = self.handle(id)?;
        let slot = self.slot_unchecked(handle);
        Some((slot.id.as_ref(), &slot.meta))
    }

    #[inline]
    pub(crate) fn live_id(&self, id: &str) -> Option<&str> {
        let handle = self.handle(id)?;
        Some(self.slot_unchecked(handle).id.as_ref())
    }

    #[inline]
    pub(crate) fn get_by_handle(&self, handle: EntityHandle) -> Option<(&str, &EntityMeta)> {
        let slot = self.slot(handle)?;
        Some((slot.id.as_ref(), &slot.meta))
    }

    #[inline]
    pub(crate) fn meta_by_handle(&self, handle: EntityHandle) -> Option<&EntityMeta> {
        self.slot(handle).map(|slot| &slot.meta)
    }

    #[inline]
    pub(crate) fn id_by_handle(&self, handle: EntityHandle) -> Option<&str> {
        self.slot(handle).map(|slot| slot.id.as_ref())
    }

    #[inline]
    pub(crate) fn ecs_by_handle(&self, handle: EntityHandle) -> Option<Entity> {
        self.slot(handle).map(|slot| slot.meta.entity)
    }

    #[inline]
    pub(crate) fn id_by_handle_live(&self, handle: EntityHandle) -> &str {
        self.slot_unchecked(handle).id.as_ref()
    }

    #[inline]
    pub(crate) fn meta_by_handle_live(&self, handle: EntityHandle) -> &EntityMeta {
        &self.slot_unchecked(handle).meta
    }

    /// Resolve a live `EntityHandle`'s canonical sorted row position in `O(log N)`
    /// without allocating or building a full `handle_to_pos` table.
    #[inline]
    pub(crate) fn position_of_handle(&self, handle: EntityHandle) -> Option<usize> {
        let slot = self.slot(handle)?;
        let uuid = if !self.has_custom_ids {
            parse_canonical_uuid(&slot.id)
        } else {
            None
        };
        self.find_sorted_pos(&slot.id, uuid).ok()
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &EntityMeta)> {
        self.sorted_handles.iter().map(|&h| {
            let slot = self.slot_unchecked(h);
            (slot.id.as_ref(), &slot.meta)
        })
    }

    #[inline]
    pub(crate) fn iter_arcs(&self) -> impl ExactSizeIterator<Item = (&Arc<str>, &EntityMeta)> {
        self.sorted_handles.iter().map(|&h| {
            let slot = self.slot_unchecked(h);
            (&slot.id, &slot.meta)
        })
    }

    #[inline]
    pub(crate) fn keys(&self) -> impl ExactSizeIterator<Item = &str> {
        self.sorted_handles
            .iter()
            .map(|&h| self.slot_unchecked(h).id.as_ref())
    }

    #[inline]
    pub(crate) fn values(&self) -> impl ExactSizeIterator<Item = &EntityMeta> {
        self.sorted_handles
            .iter()
            .map(|&h| &self.slot_unchecked(h).meta)
    }

    fn find_sorted_pos(&self, id: &str, uuid: Option<u128>) -> Result<usize, usize> {
        if !self.has_custom_ids
            && let Some(u) = uuid
        {
            return self.sorted_uuids.binary_search(&u);
        }
        self.sorted_handles
            .binary_search_by(|&h| self.slot_unchecked(h).id.as_ref().cmp(id))
    }

    /// Insert or replace an entity entry, maintaining strict canonical ascending order.
    pub(crate) fn insert(&mut self, id: Arc<str>, meta: EntityMeta) -> EntityHandle {
        let uuid = parse_canonical_uuid(&id);
        let entity = meta.entity;

        // Handle replacement of an existing ID cleanly.
        if let Some((existing_handle, _)) = self.lookup(&id) {
            if let Ok(pos) = self.find_sorted_pos(&id, uuid) {
                self.sorted_ecs[pos] = entity;
            }
            if let Some(u) = uuid {
                self.uuid_index.insert(u, (existing_handle, entity));
            } else {
                self.custom_index
                    .insert(Arc::clone(&id), (existing_handle, entity));
            }
            self.slots[existing_handle.index()] = Some(EntitySlot {
                id,
                #[cfg(test)]
                uuid,
                meta,
            });
            return existing_handle;
        }

        if uuid.is_none() && !self.has_custom_ids {
            self.has_custom_ids = true;
            self.sorted_uuids.clear();
            self.sorted_uuids.shrink_to_fit();
        }

        let handle = if let Some(idx) = self.free_slots.pop() {
            let h = EntityHandle(idx);
            self.slots[idx as usize] = Some(EntitySlot {
                id: Arc::clone(&id),
                #[cfg(test)]
                uuid,
                meta,
            });
            h
        } else {
            let idx =
                u32::try_from(self.slots.len()).expect("EntityTable slot count exceeds u32::MAX");
            self.slots.push(Some(EntitySlot {
                id: Arc::clone(&id),
                #[cfg(test)]
                uuid,
                meta,
            }));
            EntityHandle(idx)
        };

        if let Some(u) = uuid {
            self.uuid_index.insert(u, (handle, entity));
        } else {
            self.custom_index.insert(Arc::clone(&id), (handle, entity));
        }

        // Fast O(1) append path for already-sorted bulk loads (`from_scene`, `clone_live`, etc.).
        let is_append = match self.sorted_handles.last() {
            None => true,
            Some(&last_h) => {
                if !self.has_custom_ids {
                    match (uuid, self.sorted_uuids.last()) {
                        (Some(u), Some(&last_u)) => u > last_u,
                        _ => self.slot_unchecked(last_h).id.as_ref() < id.as_ref(),
                    }
                } else {
                    self.slot_unchecked(last_h).id.as_ref() < id.as_ref()
                }
            }
        };

        if is_append {
            self.sorted_handles.push(handle);
            self.sorted_ecs.push(entity);
            if !self.has_custom_ids {
                self.sorted_uuids.push(uuid.expect("canonical UUID"));
            }
        } else {
            let pos = self
                .find_sorted_pos(&id, uuid)
                .expect_err("fresh entity ID not present in sorted_handles");
            self.sorted_handles.insert(pos, handle);
            self.sorted_ecs.insert(pos, entity);
            if !self.has_custom_ids {
                self.sorted_uuids.insert(pos, uuid.expect("canonical UUID"));
            }
        }

        handle
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<EntityMeta> {
        let uuid = parse_canonical_uuid(id);
        let (handle, _) = if let Some(u) = uuid {
            self.uuid_index.remove(&u)?
        } else if self.has_custom_ids {
            self.custom_index.remove(id)?
        } else {
            return None;
        };

        let pos = self
            .find_sorted_pos(id, uuid)
            .expect("removed entity must exist in sorted_handles");
        debug_assert_eq!(self.sorted_handles[pos], handle);
        self.sorted_handles.remove(pos);
        self.sorted_ecs.remove(pos);
        if !self.has_custom_ids {
            self.sorted_uuids.remove(pos);
        }
        let slot = self.slots[handle.index()]
            .take()
            .expect("removed entity slot occupied");
        self.free_slots.push(handle.0);
        Some(slot.meta)
    }

    #[cfg(test)]
    pub(crate) fn assert_in_sync(&self) {
        assert_eq!(self.sorted_handles.len(), self.sorted_ecs.len());
        assert_eq!(
            self.uuid_index.len() + self.custom_index.len(),
            self.sorted_handles.len()
        );
        if !self.has_custom_ids {
            assert_eq!(self.sorted_uuids.len(), self.sorted_handles.len());
            assert!(self.custom_index.is_empty());
        }
        let mut prev_id: Option<&str> = None;
        for (i, &handle) in self.sorted_handles.iter().enumerate() {
            let slot = self.slot(handle).expect("sorted handle occupied");
            assert_eq!(self.sorted_ecs[i], slot.meta.entity);
            assert_eq!(
                self.lookup(slot.id.as_ref()),
                Some((handle, slot.meta.entity)),
                "index desynced for {}",
                slot.id
            );
            if let Some(prev) = prev_id {
                assert!(
                    prev < slot.id.as_ref(),
                    "EntityTable order violated: {prev} >= {}",
                    slot.id
                );
            }
            prev_id = Some(slot.id.as_ref());
            if !self.has_custom_ids {
                assert_eq!(Some(self.sorted_uuids[i]), slot.uuid);
            }
        }
    }
}

impl Index<&str> for EntityTable {
    type Output = EntityMeta;

    #[inline]
    fn index(&self, id: &str) -> &Self::Output {
        self.get(id).expect("Entity ID not found in EntityTable")
    }
}

impl Index<&String> for EntityTable {
    type Output = EntityMeta;

    #[inline]
    fn index(&self, id: &String) -> &Self::Output {
        self.get(id.as_str())
            .expect("Entity ID not found in EntityTable")
    }
}

impl<'a> IntoIterator for &'a EntityTable {
    type Item = (&'a str, &'a EntityMeta);
    type IntoIter = EntityTableIter<'a>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        EntityTableIter {
            table: self,
            index: 0,
        }
    }
}

pub(crate) struct EntityTableIter<'a> {
    table: &'a EntityTable,
    index: usize,
}

impl<'a> Iterator for EntityTableIter<'a> {
    type Item = (&'a str, &'a EntityMeta);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let &handle = self.table.sorted_handles.get(self.index)?;
        self.index += 1;
        let slot = self.table.slot_unchecked(handle);
        Some((slot.id.as_ref(), &slot.meta))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.table.sorted_handles.len() - self.index;
        (rem, Some(rem))
    }
}

impl ExactSizeIterator for EntityTableIter<'_> {}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::world::World as EcsWorld;
    use std::collections::BTreeMap;

    fn make_meta(ecs: &mut EcsWorld, label: &str, canonical_uuid: bool) -> EntityMeta {
        EntityMeta {
            label: label.to_owned(),
            parent: None,
            entity: ecs.spawn_empty().id(),
            canonical_uuid,
            label_valid: true,
        }
    }

    #[test]
    fn canonical_uuid_u128_order_matches_string_order() {
        let samples = [
            "00000000-0000-0000-0000-000000000000",
            "00000000-0000-4000-8000-000000000009",
            "00000000-0000-4000-8000-00000000000a",
            "00000000-0000-4000-8000-0000000000ff",
            "00000000-0000-4000-8000-000000000100",
            "9fffffff-ffff-4fff-8fff-ffffffffffff",
            "a0000000-0000-4000-8000-000000000000",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
        ];
        for a in samples {
            assert!(engine_model::is_canonical_uuid(a));
            let ua = parse_canonical_uuid(a).unwrap();
            for b in samples {
                let ub = parse_canonical_uuid(b).unwrap();
                assert_eq!(ua.cmp(&ub), a.cmp(b), "order mismatch for {a} vs {b}");
            }
        }
        assert!(parse_canonical_uuid("00000000-0000-4000-8000-00000000000A").is_none());
        assert!(parse_canonical_uuid("player-1").is_none());
        assert!(parse_canonical_uuid("00000000000040008000000000000001").is_none());
    }

    #[test]
    fn hybrid_canonical_and_custom_ids_preserve_exact_btreemap_order() {
        let mut ecs = EcsWorld::new();
        let mut table = EntityTable::with_capacity(8);
        let mut oracle: BTreeMap<String, Entity> = BTreeMap::new();

        let ids = [
            "a0000000-0000-4000-8000-000000000005",
            "00000000-0000-4000-8000-000000000002",
            "custom-zebra",
            "00000000-0000-4000-8000-000000000001",
            "custom-alpha",
            "00000000-0000-4000-8000-00000000000a",
            "00000000-0000-4000-8000-000000000009",
            "AAA-upper",
        ];

        for id in ids {
            let meta = make_meta(&mut ecs, id, parse_canonical_uuid(id).is_some());
            let ent = meta.entity;
            let h = table.insert(Arc::from(id), meta);
            oracle.insert(id.to_owned(), ent);
            assert_eq!(table.handle(id), Some(h));
            assert_eq!(table.id_by_handle(h), Some(id));
            assert_eq!(table.ecs_by_handle(h), Some(ent));
            table.assert_in_sync();
        }

        assert!(table.has_custom_ids());
        let table_keys: Vec<&str> = table.keys().collect();
        let oracle_keys: Vec<&str> = oracle.keys().map(String::as_str).collect();
        assert_eq!(table_keys, oracle_keys);

        // Remove a mix of canonical and custom IDs, then reinsert to verify slot recycling.
        for remove_id in ["custom-alpha", "00000000-0000-4000-8000-000000000002"] {
            assert!(table.remove(remove_id).is_some());
            oracle.remove(remove_id);
            assert!(table.handle(remove_id).is_none());
            table.assert_in_sync();
        }

        let recycled_id = "50000000-0000-4000-8000-000000000000";
        let meta = make_meta(&mut ecs, recycled_id, true);
        let ent = meta.entity;
        let h = table.insert(Arc::from(recycled_id), meta);
        oracle.insert(recycled_id.to_owned(), ent);
        assert!(h.index() < ids.len(), "expected recycled slot index");
        table.assert_in_sync();

        let table_pairs: Vec<(&str, Entity)> = table.iter().map(|(id, m)| (id, m.entity)).collect();
        let oracle_pairs: Vec<(&str, Entity)> =
            oracle.iter().map(|(id, &e)| (id.as_str(), e)).collect();
        assert_eq!(table_pairs, oracle_pairs);
    }
}
