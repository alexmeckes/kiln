//! `topology_epoch`-cached archetype-driven canonical UUID ordering index.
//!
//! Maps Bevy [`ComponentId`]s to pre-sorted `Arc<[(EntityHandle, Entity)]>` slices in
//! strict canonical ascending UUID order, rebuilt lazily at most once per component per
//! `topology_epoch`. Steady-state calls to `iter`, `iter_handles`, `iter_pair`,
//! `iter_pair_handles`, `iter_views_with`, `query`, `query_into`, and single-component
//! `TypedQuery` perform zero heap allocations and touch only matching entities.
//!
//! Host-only transient acceleration structure: never serialized, hashed, or checkpointed.

use crate::{
    Component, EcsWorld, EngineWorld, Entity, EntityHandle, EntityView, entity_table::EntityTable,
    typed_queries::RuntimeEntityId,
};
use bevy_ecs::{component::ComponentId, world::WorldId};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    marker::PhantomData,
    sync::{Arc, RwLock},
};

/// Canonical ascending UUID order slice of `(EntityHandle, Entity)` pairs for a component.
pub(crate) type OrderedEntitySlice = Arc<[(EntityHandle, Entity)]>;

/// Lazily-populated per-`ComponentId` canonical order cache keyed by `topology_epoch`.
#[derive(Default)]
pub(crate) struct ArchetypeOrderIndex {
    ecs_id: Option<WorldId>,
    topology_epoch: u64,
    world_swap_epoch: u64,
    archetype_count: usize,
    entity_count: usize,
    /// Dense table indexed by `ComponentId::index()`.
    /// - `None`: not yet built for this topology epoch.
    /// - `Some(None)`: built and empty (0 matching live entities).
    /// - `Some(Some(arc))`: built and non-empty in strict canonical UUID order.
    by_component: Vec<Option<Option<OrderedEntitySlice>>>,
    #[cfg(test)]
    epoch_resets: u64,
    #[cfg(test)]
    component_builds: u64,
    #[cfg(test)]
    cache_hits: AtomicU64,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ArchetypeOrderIndexStats {
    pub(crate) epoch_resets: u64,
    pub(crate) component_builds: u64,
    pub(crate) cache_hits: u64,
}

impl ArchetypeOrderIndex {
    #[inline]
    fn is_fresh(
        &self,
        ecs_id: WorldId,
        topology_epoch: u64,
        world_swap_epoch: u64,
        archetype_count: usize,
        entity_count: usize,
    ) -> bool {
        self.ecs_id == Some(ecs_id)
            && self.topology_epoch == topology_epoch
            && self.world_swap_epoch == world_swap_epoch
            && self.archetype_count == archetype_count
            && self.entity_count == entity_count
    }

    pub(crate) fn get_or_build(
        lock: &RwLock<Self>,
        ecs: &EcsWorld,
        entities: &EntityTable,
        topology_epoch: u64,
        world_swap_epoch: u64,
        comp_id: ComponentId,
    ) -> Option<OrderedEntitySlice> {
        let ecs_id = ecs.id();
        let archetype_count = ecs.archetypes().len();
        let entity_count = entities.len();
        if entity_count == 0 {
            return None;
        }
        let comp_idx = comp_id.index();

        // Lock-sharing read fast path: zero heap allocations, no write contention across
        // concurrent `ParallelWave` / `ReadWorld` readers.
        if let Ok(guard) = lock.read()
            && guard.is_fresh(
                ecs_id,
                topology_epoch,
                world_swap_epoch,
                archetype_count,
                entity_count,
            )
            && let Some(Some(entry)) = guard.by_component.get(comp_idx)
        {
            #[cfg(test)]
            guard.cache_hits.fetch_add(1, Ordering::Relaxed);
            return entry.as_ref().map(Arc::clone);
        }

        // Slow path: populate this component's canonical slice under exclusive lock.
        if let Ok(mut guard) = lock.write() {
            if !guard.is_fresh(
                ecs_id,
                topology_epoch,
                world_swap_epoch,
                archetype_count,
                entity_count,
            ) {
                guard.by_component.fill(None);
                let comp_len = ecs.components().len().max(comp_idx + 1);
                if guard.by_component.len() != comp_len {
                    guard.by_component.resize(comp_len, None);
                }
                guard.ecs_id = Some(ecs_id);
                guard.topology_epoch = topology_epoch;
                guard.world_swap_epoch = world_swap_epoch;
                guard.archetype_count = archetype_count;
                guard.entity_count = entity_count;
                #[cfg(test)]
                {
                    guard.epoch_resets += 1;
                }
            } else if comp_idx >= guard.by_component.len() {
                // Dormant component newly registered in the same topology epoch: extend table
                // without invalidating cached entries for unaffected existing components.
                let comp_len = ecs.components().len().max(comp_idx + 1);
                guard.by_component.resize(comp_len, None);
            }

            if let Some(entry) = &guard.by_component[comp_idx] {
                #[cfg(test)]
                guard.cache_hits.fetch_add(1, Ordering::Relaxed);
                return entry.as_ref().map(Arc::clone);
            }

            let built = build_component_order(ecs, entities, comp_id);
            let result = built.as_ref().map(Arc::clone);
            guard.by_component[comp_idx] = Some(built);
            #[cfg(test)]
            {
                guard.component_builds += 1;
            }
            return result;
        }

        // Poison fallback: compute directly without panicking.
        build_component_order(ecs, entities, comp_id)
    }

    /// Partially invalidate ONLY the cached slices for `touched` component IDs on a
    /// structural edit (spawn, despawn, insert/remove component, reparent) instead of
    /// wiping all unaffected component slices.
    ///
    /// Safe because `EntityTable` slot indices (`EntityHandle`) and `bevy_ecs::Entity`
    /// IDs of surviving entities never move across in-place spawns, despawns, or component
    /// additions/removals, so every untouched component's canonical UUID-sorted slice
    /// remains 100% exact.
    pub(crate) fn invalidate_components(
        &mut self,
        ecs: &EcsWorld,
        entity_count: usize,
        new_topology_epoch: u64,
        world_swap_epoch: u64,
        touched: &[ComponentId],
    ) {
        if self.ecs_id != Some(ecs.id())
            || self.world_swap_epoch != world_swap_epoch
            || self.topology_epoch.wrapping_add(1) != new_topology_epoch
        {
            // Not yet populated or missed an epoch transition: let the next `get_or_build`
            // perform a full reset cleanly.
            return;
        }
        let component_count = ecs.components().len();
        if component_count > self.by_component.len() {
            self.by_component.resize(component_count, None);
        }
        for &comp_id in touched {
            let idx = comp_id.index();
            if idx < self.by_component.len() {
                self.by_component[idx] = None;
            }
        }
        self.topology_epoch = new_topology_epoch;
        self.archetype_count = ecs.archetypes().len();
        self.entity_count = entity_count;
    }

    #[cfg(test)]
    pub(crate) fn stats(lock: &RwLock<Self>) -> ArchetypeOrderIndexStats {
        let guard = lock.read().expect("ArchetypeOrderIndex lock");
        ArchetypeOrderIndexStats {
            epoch_resets: guard.epoch_resets,
            component_builds: guard.component_builds,
            cache_hits: guard.cache_hits.load(Ordering::Relaxed),
        }
    }
}

/// Build the canonical ascending UUID order `(EntityHandle, Entity)` slice for `comp_id`.
///
/// Strategy chosen purely by matching archetype cardinality:
/// - `0`: return `None` immediately (O(A) archetypes, zero allocations).
/// - `total_entities`: direct copy from `EntityTable`'s canonical slices (O(N), zero sorting).
/// - sparse (`matching * 4 < total_entities`): touch ONLY matching archetypes and sort ONLY
///   those `K` entities by `u128` UUID (or `&str` for custom IDs) in O(A + K log K).
/// - dense (`matching * 4 >= total_entities`): build a tiny per-archetype mask and filter
///   `EntityTable`'s canonical slices in O(N) with zero sorting.
fn build_component_order(
    ecs: &EcsWorld,
    entities: &EntityTable,
    comp_id: ComponentId,
) -> Option<OrderedEntitySlice> {
    let total_entities = entities.len();
    if total_entities == 0 {
        return None;
    }

    let archetypes = ecs.archetypes();
    let mut matching_entities = 0usize;
    for archetype in archetypes.iter() {
        if !archetype.is_empty() && archetype.contains(comp_id) {
            matching_entities += archetype.len() as usize;
        }
    }
    if matching_entities == 0 {
        return None;
    }

    if matching_entities == total_entities {
        let mut out = Vec::with_capacity(total_entities);
        out.extend(
            entities
                .ordered_handles()
                .iter()
                .copied()
                .zip(entities.ordered_ecs().iter().copied()),
        );
        return Some(Arc::from(out));
    }

    if matching_entities.saturating_mul(4) < total_entities {
        if !entities.has_custom_ids() {
            let mut keyed: Vec<(u128, EntityHandle, Entity)> =
                Vec::with_capacity(matching_entities);
            for archetype in archetypes.iter() {
                if archetype.is_empty() || !archetype.contains(comp_id) {
                    continue;
                }
                for arch_entity in archetype.entities() {
                    let entity = arch_entity.id();
                    if let Some(rt) = ecs.get::<RuntimeEntityId>(entity) {
                        keyed.push((
                            rt.uuid.expect("canonical UUID when !has_custom_ids"),
                            rt.handle,
                            entity,
                        ));
                    }
                }
            }
            if keyed.is_empty() {
                return None;
            }
            if keyed.len() > 1 {
                keyed.sort_unstable_by_key(|&(uuid, _, _)| uuid);
            }
            let out: Vec<(EntityHandle, Entity)> = keyed
                .into_iter()
                .map(|(_, handle, entity)| (handle, entity))
                .collect();
            return Some(Arc::from(out));
        }

        let mut keyed: Vec<(&str, EntityHandle, Entity)> = Vec::with_capacity(matching_entities);
        for archetype in archetypes.iter() {
            if archetype.is_empty() || !archetype.contains(comp_id) {
                continue;
            }
            for arch_entity in archetype.entities() {
                let entity = arch_entity.id();
                if let Some(rt) = ecs.get::<RuntimeEntityId>(entity) {
                    keyed.push((rt.id.as_ref(), rt.handle, entity));
                }
            }
        }
        if keyed.is_empty() {
            return None;
        }
        if keyed.len() > 1 {
            keyed.sort_unstable_by(|a, b| a.0.cmp(b.0));
        }
        let out: Vec<(EntityHandle, Entity)> = keyed
            .into_iter()
            .map(|(_, handle, entity)| (handle, entity))
            .collect();
        return Some(Arc::from(out));
    }

    let mut arch_matches = vec![false; archetypes.len()];
    for archetype in archetypes.iter() {
        if !archetype.is_empty() && archetype.contains(comp_id) {
            arch_matches[archetype.id().index()] = true;
        }
    }
    let mut out = Vec::with_capacity(matching_entities);
    for (&handle, &entity) in entities
        .ordered_handles()
        .iter()
        .zip(entities.ordered_ecs().iter())
    {
        let arch_idx = ecs.entity(entity).archetype().id().index();
        if arch_matches[arch_idx] {
            out.push((handle, entity));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(Arc::from(out))
    }
}

pub(crate) struct ComponentHandleIter<'a, T: Component> {
    ecs: &'a EcsWorld,
    entries: Option<OrderedEntitySlice>,
    index: usize,
    _marker: PhantomData<&'a T>,
}

impl<'a, T: Component> ComponentHandleIter<'a, T> {
    #[inline]
    pub(crate) fn new(ecs: &'a EcsWorld, entries: Option<OrderedEntitySlice>) -> Self {
        Self {
            ecs,
            entries,
            index: 0,
            _marker: PhantomData,
        }
    }
}

impl<'a, T: Component> Iterator for ComponentHandleIter<'a, T> {
    type Item = (EntityHandle, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let entries = self.entries.as_deref()?;
        while self.index < entries.len() {
            let (handle, entity) = entries[self.index];
            self.index += 1;
            if let Some(val) = self.ecs.get::<T>(entity) {
                return Some((handle, val));
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self
            .entries
            .as_deref()
            .map_or(0, |slice| slice.len().saturating_sub(self.index));
        (rem, Some(rem))
    }
}

pub(crate) struct ComponentIter<'a, T: Component> {
    world: &'a EngineWorld,
    entries: Option<OrderedEntitySlice>,
    index: usize,
    _marker: PhantomData<&'a T>,
}

impl<'a, T: Component> ComponentIter<'a, T> {
    #[inline]
    pub(crate) fn new(world: &'a EngineWorld, entries: Option<OrderedEntitySlice>) -> Self {
        Self {
            world,
            entries,
            index: 0,
            _marker: PhantomData,
        }
    }
}

impl<'a, T: Component> Iterator for ComponentIter<'a, T> {
    type Item = (&'a str, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let entries = self.entries.as_deref()?;
        while self.index < entries.len() {
            let (handle, entity) = entries[self.index];
            self.index += 1;
            if let Some(val) = self.world.ecs.get::<T>(entity) {
                let id = self.world.entities.id_by_handle_live(handle);
                return Some((id, val));
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self
            .entries
            .as_deref()
            .map_or(0, |slice| slice.len().saturating_sub(self.index));
        (rem, Some(rem))
    }
}

pub(crate) struct ComponentViewIter<'a, T: Component> {
    world: &'a EngineWorld,
    entries: Option<OrderedEntitySlice>,
    index: usize,
    _marker: PhantomData<&'a T>,
}

impl<'a, T: Component> ComponentViewIter<'a, T> {
    #[inline]
    pub(crate) fn new(world: &'a EngineWorld, entries: Option<OrderedEntitySlice>) -> Self {
        Self {
            world,
            entries,
            index: 0,
            _marker: PhantomData,
        }
    }
}

impl<'a, T: Component> Iterator for ComponentViewIter<'a, T> {
    type Item = (EntityView<'a>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let entries = self.entries.as_deref()?;
        while self.index < entries.len() {
            let (handle, entity) = entries[self.index];
            self.index += 1;
            let entity_ref = self.world.ecs.entity(entity);
            if let Some(val) = entity_ref.get::<T>()
                && let Some((id, meta)) = self.world.entities.get_by_handle(handle)
            {
                return Some((
                    EntityView::new_unchecked(self.world, handle, id, meta, entity_ref),
                    val,
                ));
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self
            .entries
            .as_deref()
            .map_or(0, |slice| slice.len().saturating_sub(self.index));
        (0, Some(rem))
    }
}

pub(crate) struct ComponentPairHandleIter<'a, A: Component, B: Component> {
    ecs: &'a EcsWorld,
    entries: Option<OrderedEntitySlice>,
    index: usize,
    probe_b_first: bool,
    _marker: PhantomData<(&'a A, &'a B)>,
}

impl<'a, A: Component, B: Component> ComponentPairHandleIter<'a, A, B> {
    #[inline]
    pub(crate) fn new(
        ecs: &'a EcsWorld,
        entries: Option<OrderedEntitySlice>,
        probe_b_first: bool,
    ) -> Self {
        Self {
            ecs,
            entries,
            index: 0,
            probe_b_first,
            _marker: PhantomData,
        }
    }
}

impl<'a, A: Component, B: Component> Iterator for ComponentPairHandleIter<'a, A, B> {
    type Item = (EntityHandle, &'a A, &'a B);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let entries = self.entries.as_deref()?;
        while self.index < entries.len() {
            let (handle, entity) = entries[self.index];
            self.index += 1;
            let entity_ref = self.ecs.entity(entity);
            let pair = if self.probe_b_first {
                entity_ref
                    .get::<B>()
                    .and_then(|b| entity_ref.get::<A>().map(|a| (a, b)))
            } else {
                entity_ref
                    .get::<A>()
                    .and_then(|a| entity_ref.get::<B>().map(|b| (a, b)))
            };
            if let Some((a, b)) = pair {
                return Some((handle, a, b));
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self
            .entries
            .as_deref()
            .map_or(0, |slice| slice.len().saturating_sub(self.index));
        (0, Some(rem))
    }
}

pub(crate) struct ComponentPairIter<'a, A: Component, B: Component> {
    world: &'a EngineWorld,
    entries: Option<OrderedEntitySlice>,
    index: usize,
    probe_b_first: bool,
    _marker: PhantomData<(&'a A, &'a B)>,
}

impl<'a, A: Component, B: Component> ComponentPairIter<'a, A, B> {
    #[inline]
    pub(crate) fn new(
        world: &'a EngineWorld,
        entries: Option<OrderedEntitySlice>,
        probe_b_first: bool,
    ) -> Self {
        Self {
            world,
            entries,
            index: 0,
            probe_b_first,
            _marker: PhantomData,
        }
    }
}

impl<'a, A: Component, B: Component> Iterator for ComponentPairIter<'a, A, B> {
    type Item = (&'a str, &'a A, &'a B);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let entries = self.entries.as_deref()?;
        while self.index < entries.len() {
            let (handle, entity) = entries[self.index];
            self.index += 1;
            let entity_ref = self.world.ecs.entity(entity);
            let pair = if self.probe_b_first {
                entity_ref
                    .get::<B>()
                    .and_then(|b| entity_ref.get::<A>().map(|a| (a, b)))
            } else {
                entity_ref
                    .get::<A>()
                    .and_then(|a| entity_ref.get::<B>().map(|b| (a, b)))
            };
            if let Some((a, b)) = pair {
                let id = self.world.entities.id_by_handle_live(handle);
                return Some((id, a, b));
            }
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self
            .entries
            .as_deref()
            .map_or(0, |slice| slice.len().saturating_sub(self.index));
        (0, Some(rem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EngineBuilder, EntityBatch, InputState, PresentationMode, SystemDescriptor, Transform,
        ValidationPolicy,
        typed_queries::{Exclude, OptionalRead, OptionalWrite, Read, TypedQuery, Write},
    };
    use engine_model::{EntityDef, Scene};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    const DENSE_NAME: &str = "test.arch_idx.dense@1";
    const SPARSE_NAME: &str = "test.arch_idx.sparse@1";
    const EXTRA_NAME: &str = "test.arch_idx.extra@1";
    const DORMANT_NAME: &str = "test.arch_idx.dormant@1";

    #[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct DenseTag(u32);

    #[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct SparseTag(u32);

    #[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct ExtraTag(u32);

    #[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct DormantTag(u32);

    fn uuid(n: usize) -> String {
        format!("ab000000-0000-4000-8000-{n:012}")
    }

    fn make_entity(index: usize, dense: bool, sparse: bool, extra: bool) -> EntityDef {
        let mut components = BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [index as f32, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            }),
        )]);
        if dense {
            components.insert(DENSE_NAME.into(), json!(DenseTag(index as u32)));
        }
        if sparse {
            components.insert(SPARSE_NAME.into(), json!(SparseTag(index as u32 * 10)));
        }
        if extra {
            components.insert(EXTRA_NAME.into(), json!(ExtraTag(index as u32 * 100)));
        }
        EntityDef {
            label: format!("E{index}"),
            parent: None,
            components,
        }
    }

    fn register_tags(b: &mut EngineBuilder) {
        b.register_component::<DenseTag>(DENSE_NAME, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<SparseTag>(SPARSE_NAME, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<ExtraTag>(EXTRA_NAME, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<DormantTag>(DORMANT_NAME, json!({}), |_| Ok(()))
            .unwrap();
    }

    fn oracle_single<T: Component + Clone>(world: &EngineWorld) -> Vec<(EntityHandle, String, T)> {
        world
            .entities
            .ordered_handles()
            .iter()
            .zip(world.entities.ordered_ecs().iter())
            .filter_map(|(&handle, &entity)| {
                let val = world.ecs.get::<T>(entity)?;
                let id = world.entities.id_by_handle_live(handle).to_owned();
                Some((handle, id, val.clone()))
            })
            .collect()
    }

    fn oracle_pair<A: Component + Clone, B: Component + Clone>(
        world: &EngineWorld,
    ) -> Vec<(EntityHandle, String, A, B)> {
        world
            .entities
            .ordered_handles()
            .iter()
            .zip(world.entities.ordered_ecs().iter())
            .filter_map(|(&handle, &entity)| {
                let a = world.ecs.get::<A>(entity)?;
                let b = world.ecs.get::<B>(entity)?;
                let id = world.entities.id_by_handle_live(handle).to_owned();
                Some((handle, id, a.clone(), b.clone()))
            })
            .collect()
    }

    fn assert_single_parity<T: Component + Clone + PartialEq + std::fmt::Debug>(
        world: &EngineWorld,
    ) {
        let expected = oracle_single::<T>(world);
        let expected_ids: Vec<String> = expected.iter().map(|(_, id, _)| id.clone()).collect();
        let expected_handles: Vec<(EntityHandle, T)> =
            expected.iter().map(|(h, _, v)| (*h, v.clone())).collect();
        let expected_id_vals: Vec<(String, T)> = expected
            .iter()
            .map(|(_, id, v)| (id.clone(), v.clone()))
            .collect();

        let got_handles: Vec<(EntityHandle, T)> = world
            .iter_handles::<T>()
            .map(|(h, v)| (h, v.clone()))
            .collect();
        assert_eq!(got_handles, expected_handles);

        let got_iter: Vec<(String, T)> = world
            .iter::<T>()
            .map(|(id, v)| (id.to_owned(), v.clone()))
            .collect();
        assert_eq!(got_iter, expected_id_vals);

        let got_views: Vec<(EntityHandle, String, T)> = world
            .iter_views_with::<T>()
            .map(|(v, c)| (v.handle(), v.id().to_owned(), c.clone()))
            .collect();
        assert_eq!(got_views, expected);

        assert_eq!(world.query::<T>(), expected_ids);
        let mut buf = vec!["stale".to_owned(), "placeholder".to_owned()];
        world.query_into::<T>(&mut buf);
        assert_eq!(buf, expected_ids);
    }

    fn assert_pair_parity<
        A: Component + Clone + PartialEq + std::fmt::Debug,
        B: Component + Clone + PartialEq + std::fmt::Debug,
    >(
        world: &EngineWorld,
    ) {
        let expected = oracle_pair::<A, B>(world);
        let expected_handles: Vec<(EntityHandle, A, B)> = expected
            .iter()
            .map(|(h, _, a, b)| (*h, a.clone(), b.clone()))
            .collect();
        let expected_ids: Vec<(String, A, B)> = expected
            .iter()
            .map(|(_, id, a, b)| (id.clone(), a.clone(), b.clone()))
            .collect();

        let got_handles: Vec<(EntityHandle, A, B)> = world
            .iter_pair_handles::<A, B>()
            .map(|(h, a, b)| (h, a.clone(), b.clone()))
            .collect();
        assert_eq!(got_handles, expected_handles);

        let got_ids: Vec<(String, A, B)> = world
            .iter_pair::<A, B>()
            .map(|(id, a, b)| (id.to_owned(), a.clone(), b.clone()))
            .collect();
        assert_eq!(got_ids, expected_ids);
    }

    fn assert_all_parity(
        world: &mut EngineWorld,
        q_sparse: &mut TypedQuery<Read<SparseTag>>,
        q_pair: &mut TypedQuery<(Read<DenseTag>, Read<SparseTag>)>,
        q_excl: &mut TypedQuery<(Read<DenseTag>, OptionalRead<SparseTag>), Exclude<ExtraTag>>,
    ) {
        world.assert_entity_index_in_sync();
        assert_single_parity::<Transform>(world);
        assert_single_parity::<DenseTag>(world);
        assert_single_parity::<SparseTag>(world);
        assert_single_parity::<ExtraTag>(world);
        assert_single_parity::<DormantTag>(world);

        assert_pair_parity::<DenseTag, SparseTag>(world);
        assert_pair_parity::<SparseTag, DenseTag>(world);
        assert_pair_parity::<Transform, SparseTag>(world);
        assert_pair_parity::<SparseTag, ExtraTag>(world);
        assert_pair_parity::<DenseTag, DormantTag>(world);

        // Nested simultaneous iterators must never deadlock or interfere.
        let mut nested_count = 0usize;
        for (h1, _) in world.iter_handles::<SparseTag>() {
            for (h2, _) in world.iter_handles::<SparseTag>() {
                if h1 == h2 {
                    nested_count += 1;
                }
            }
        }
        assert_eq!(nested_count, oracle_single::<SparseTag>(world).len());

        // TypedQuery single-component (shared index path).
        let expected_sparse: Vec<(String, SparseTag)> = oracle_single::<SparseTag>(world)
            .into_iter()
            .map(|(_, id, v)| (id, v))
            .collect();
        let mut got_q_sparse = Vec::new();
        q_sparse
            .for_each(world, |id, s| {
                got_q_sparse.push((id.to_owned(), s.clone()));
                Ok(())
            })
            .unwrap();
        assert_eq!(got_q_sparse, expected_sparse);

        // TypedQuery pair (owned cached order path).
        let expected_pair: Vec<(String, DenseTag, SparseTag)> =
            oracle_pair::<DenseTag, SparseTag>(world)
                .into_iter()
                .map(|(_, id, d, s)| (id, d, s))
                .collect();
        let mut got_q_pair = Vec::new();
        q_pair
            .for_each(world, |id, (d, s)| {
                got_q_pair.push((id.to_owned(), d.clone(), s.clone()));
                Ok(())
            })
            .unwrap();
        assert_eq!(got_q_pair, expected_pair);

        // TypedQuery optional + exclusion.
        let expected_excl: Vec<(String, DenseTag, Option<SparseTag>)> = world
            .entities
            .ordered_handles()
            .iter()
            .zip(world.entities.ordered_ecs().iter())
            .filter_map(|(&h, &e)| {
                if world.ecs.get::<ExtraTag>(e).is_some() {
                    return None;
                }
                let d = world.ecs.get::<DenseTag>(e)?.clone();
                let s = world.ecs.get::<SparseTag>(e).cloned();
                Some((world.entities.id_by_handle_live(h).to_owned(), d, s))
            })
            .collect();
        let mut got_q_excl = Vec::new();
        q_excl
            .for_each(world, |id, (d, s)| {
                got_q_excl.push((id.to_owned(), d.clone(), s.cloned()));
                Ok(())
            })
            .unwrap();
        assert_eq!(got_q_excl, expected_excl);
    }

    #[test]
    fn canonical_order_parity_across_spawns_despawns_component_edits_and_fast_restore() {
        let mut b = EngineBuilder::new();
        register_tags(&mut b);

        let mut entities = BTreeMap::new();
        for i in 0..80 {
            // Mix full (Transform), dense (~50%), sparse (~10%), and extra (~5%).
            entities.insert(
                uuid(i * 3 + 10),
                make_entity(i, i % 2 == 0, i % 11 == 0, i % 17 == 0),
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000001".into(),
            label: "arch-idx-parity".into(),
            entities,
        };
        let engine = b.build(scene, 42).unwrap();
        let mut world = engine.world().clone_live();
        let snap_initial = world.fast_snapshot();

        let mut q_sparse = TypedQuery::<Read<SparseTag>>::new();
        let mut q_pair = TypedQuery::<(Read<DenseTag>, Read<SparseTag>)>::new();
        let mut q_excl =
            TypedQuery::<(Read<DenseTag>, OptionalRead<SparseTag>), Exclude<ExtraTag>>::new();

        // 1. Initial load.
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        // 2. Spawn interleaved UUIDs (before, middle, after existing UUIDs).
        world
            .spawn(&uuid(1), make_entity(901, true, true, false))
            .unwrap();
        world
            .spawn(&uuid(56), make_entity(902, false, true, true))
            .unwrap();
        world
            .spawn(&uuid(999), make_entity(903, true, true, true))
            .unwrap();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        // 3. Despawn + respawn to exercise EntityHandle slot recycling.
        world.despawn(&uuid(10)).unwrap();
        world.despawn(&uuid(11 * 3 + 10)).unwrap();
        world.despawn(&uuid(56)).unwrap();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        world
            .spawn(&uuid(2), make_entity(904, true, true, false))
            .unwrap();
        world
            .spawn(&uuid(146), make_entity(905, true, false, true))
            .unwrap();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        // 4. Component add/remove, including draining SparseTag to empty and re-populating.
        let sparse_ids = world.query::<SparseTag>();
        for id in &sparse_ids {
            assert!(world.remove_component::<SparseTag>(id).unwrap());
        }
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);
        world.insert(&uuid(2), SparseTag(777)).unwrap();
        world.insert(&uuid(999), SparseTag(888)).unwrap();
        world.remove_component::<ExtraTag>(&uuid(999)).unwrap();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        // 5. EntityBatch replacement (swaps backing EcsWorld).
        world
            .apply_entity_batch(EntityBatch {
                spawn: BTreeMap::from([(uuid(3), make_entity(906, true, true, false))]),
                replace: BTreeMap::from([(uuid(999), make_entity(907, false, true, false))]),
                despawn: BTreeSet::from([uuid(1)]),
            })
            .unwrap();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        // 6. Different-topology fast_restore back to initial snapshot.
        world.fast_restore(&snap_initial).unwrap();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);

        // 7. Same-topology fast_restore after in-place value mutations.
        let snap_same = world.fast_snapshot();
        if let Some(s) = world.get_mut::<SparseTag>(&uuid(10)) {
            s.0 = 123_456;
        }
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);
        world.fast_restore(&snap_same).unwrap();
        assert_eq!(world.get::<SparseTag>(&uuid(10)).unwrap().0, 0);
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);
    }

    #[test]
    fn custom_non_uuid_ids_preserve_exact_canonical_order() {
        let mut b = EngineBuilder::new();
        register_tags(&mut b);
        let engine = b
            .build(
                Scene {
                    schema_version: 1,
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    label: "custom-ids".into(),
                    entities: BTreeMap::from([(uuid(10), make_entity(10, true, true, false))]),
                },
                7,
            )
            .unwrap();
        let mut world = engine.world().clone_live();
        // Insert mixed canonical and custom IDs directly to exercise the custom-ID sort branch.
        for (idx, custom_id) in [
            "zebra-entity",
            "AAA-first",
            "00000000-0000-4000-8000-000000000005",
            "middle-entity",
            "custom-sparse-1",
            "custom-sparse-2",
            "custom-dense-1",
            "custom-dense-2",
            "custom-dense-3",
            "custom-dense-4",
        ]
        .iter()
        .enumerate()
        {
            world
                .insert_entity(custom_id, make_entity(idx, idx % 2 == 0, idx < 3, idx == 1))
                .unwrap();
        }
        world.bump_topology_token();
        assert!(world.entities.has_custom_ids());

        let mut q_sparse = TypedQuery::<Read<SparseTag>>::new();
        let mut q_pair = TypedQuery::<(Read<DenseTag>, Read<SparseTag>)>::new();
        let mut q_excl =
            TypedQuery::<(Read<DenseTag>, OptionalRead<SparseTag>), Exclude<ExtraTag>>::new();
        assert_all_parity(&mut world, &mut q_sparse, &mut q_pair, &mut q_excl);
    }

    #[test]
    fn archetype_order_index_rebuilds_only_on_topology_epoch_change_and_hits_cache_in_steady_state()
    {
        let mut b = EngineBuilder::new();
        register_tags(&mut b);

        let mut entities = BTreeMap::new();
        for i in 0..64 {
            entities.insert(
                uuid(i),
                make_entity(i, i % 2 == 0, i % 16 == 0, i % 32 == 0),
            );
        }
        let engine = b
            .build(
                Scene {
                    schema_version: 1,
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    label: "cache-hits".into(),
                    entities,
                },
                9,
            )
            .unwrap();
        let mut world = engine.world().clone_live();
        let mut q_single = TypedQuery::<Write<SparseTag>>::new();
        let mut q_compound = TypedQuery::<(Write<DenseTag>, Read<Transform>)>::new();

        // Initial warm-up populates the cache once for this topology_epoch.
        assert_eq!(world.iter::<SparseTag>().count(), 4);
        assert_eq!(world.iter_handles::<DenseTag>().count(), 32);
        assert_eq!(world.iter_pair::<DenseTag, SparseTag>().count(), 4);
        q_single
            .for_each(&mut world, |_, s| {
                s.0 += 1;
                Ok(())
            })
            .unwrap();
        q_compound
            .for_each(&mut world, |_, (d, _)| {
                d.0 += 1;
                Ok(())
            })
            .unwrap();

        let topo_before = world.topology_epoch();
        let stats_before = ArchetypeOrderIndex::stats(&world.archetype_order_index);
        let single_rebuilds_before = q_single.order_rebuilds();
        let compound_rebuilds_before = q_compound.order_rebuilds();
        assert_eq!(stats_before.epoch_resets, 1);
        assert_eq!(stats_before.component_builds, 2); // SparseTag + DenseTag

        // 16 steady-state iterations with in-place writes: zero rebuilds, all cache hits.
        let mut query_buf = Vec::new();
        world.query_into::<SparseTag>(&mut query_buf);
        let id0 = uuid(0);
        let h0 = world.entity_handle(&id0).unwrap();

        let run_steady_state = |world: &mut EngineWorld,
                                q_single: &mut TypedQuery<Write<SparseTag>>,
                                q_compound: &mut TypedQuery<(Write<DenseTag>, Read<Transform>)>,
                                query_buf: &mut Vec<String>| {
            for _ in 0..16 {
                world.get_mut_by_handle::<SparseTag>(h0).unwrap().0 += 1;
                world.get_mut::<DenseTag>(&id0).unwrap().0 += 1;
                assert_eq!(world.iter::<SparseTag>().count(), 4);
                assert_eq!(world.iter_handles::<DenseTag>().count(), 32);
                assert_eq!(world.iter_pair::<DenseTag, SparseTag>().count(), 4);
                assert_eq!(world.iter_pair_handles::<SparseTag, DenseTag>().count(), 4);
                assert_eq!(world.iter_views_with::<SparseTag>().count(), 4);
                world.query_into::<SparseTag>(query_buf);
                assert_eq!(query_buf.len(), 4);
                q_single
                    .for_each(world, |_, s| {
                        s.0 += 1;
                        Ok(())
                    })
                    .unwrap();
                q_compound
                    .for_each(world, |_, (d, _)| {
                        d.0 += 1;
                        Ok(())
                    })
                    .unwrap();
            }
        };

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (_, allocs, bytes) =
                crate::entity_lifecycle::staging_bench::count_thread_allocs(|| {
                    run_steady_state(&mut world, &mut q_single, &mut q_compound, &mut query_buf);
                });
            assert_eq!(
                allocs, 0,
                "steady-state cached queries must perform 0 heap allocations (saw {allocs} allocs, {bytes} bytes)"
            );
        }
        #[cfg(target_arch = "wasm32")]
        run_steady_state(&mut world, &mut q_single, &mut q_compound, &mut query_buf);

        let stats_after = ArchetypeOrderIndex::stats(&world.archetype_order_index);
        assert_eq!(world.topology_epoch(), topo_before);
        assert_eq!(stats_after.epoch_resets, stats_before.epoch_resets);
        assert_eq!(stats_after.component_builds, stats_before.component_builds);
        assert!(stats_after.cache_hits > stats_before.cache_hits + 100);
        assert_eq!(q_single.order_rebuilds(), single_rebuilds_before);
        assert_eq!(q_compound.order_rebuilds(), compound_rebuilds_before);

        // Replacing an existing component via `insert` does NOT bump topology_epoch or rebuild.
        world.insert(&uuid(0), SparseTag(42)).unwrap();
        assert_eq!(world.topology_epoch(), topo_before);
        assert_eq!(world.iter::<SparseTag>().count(), 4);
        assert_eq!(
            ArchetypeOrderIndex::stats(&world.archetype_order_index).epoch_resets,
            stats_before.epoch_resets
        );

        // Adding SparseTag to an entity lacking it bumps topology_epoch and partially invalidates
        // ONLY SparseTag without wiping unaffected cached component slices like DenseTag.
        world.insert(&uuid(1), SparseTag(99)).unwrap();
        assert!(world.topology_epoch() > topo_before);
        assert_eq!(world.iter::<SparseTag>().count(), 5);
        assert_eq!(world.iter::<DenseTag>().count(), 32);
        q_compound.for_each(&mut world, |_, _| Ok(())).unwrap();
        let stats_post_add = ArchetypeOrderIndex::stats(&world.archetype_order_index);
        assert_eq!(stats_post_add.epoch_resets, stats_before.epoch_resets);
        assert_eq!(
            stats_post_add.component_builds,
            stats_before.component_builds + 1
        );
        assert_eq!(q_compound.order_rebuilds(), compound_rebuilds_before + 1);
    }

    #[test]
    fn typed_query_write_avoids_ecs_scan_and_preserves_o_dirty_and_exact_canonical_hash() {
        let mut b = EngineBuilder::new();
        register_tags(&mut b);
        b.add_system(SystemDescriptor::new("typed.write.sparse"), |world, _| {
            // Mutate only the 3 entities carrying SparseTag via Write<SparseTag>.
            world.for_each_cached_typed::<Write<SparseTag>, ()>(|_, s| {
                s.0 = s.0.wrapping_add(1);
                Ok(())
            })?;
            // Visit all 120 entities with OptionalWrite<SparseTag>; only the 3 entities where
            // SparseTag is actually present should be marked dirty.
            world.for_each_cached_typed::<(Read<Transform>, OptionalWrite<SparseTag>), ()>(
                |_, (_, opt_s)| {
                    if let Some(s) = opt_s {
                        s.0 = s.0.wrapping_add(2);
                    }
                    Ok(())
                },
            )?;
            Ok(())
        })
        .unwrap();

        let mut entities = BTreeMap::new();
        for i in 0..120 {
            entities.insert(uuid(i), make_entity(i, i % 4 == 0, i < 3, false));
        }
        let mut engine = b
            .build(
                Scene {
                    schema_version: 1,
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    label: "typed-write-o-dirty".into(),
                    entities,
                },
                13,
            )
            .unwrap();
        engine
            .set_validation_policy(ValidationPolicy::Full)
            .unwrap();
        engine.set_presentation_mode(PresentationMode::Disabled);

        // Tick 0 initializes caches (world_swapped = true on first tick).
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            crate::canonical_hash::state::hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            crate::canonical_hash::state::fast_hash_uncached(&engine).unwrap()
        );

        // Steady-state ticks: TypedQuery<Write> must NEVER set hash_needs_ecs_scan, must keep
        // TickDirty and WorldValidationCache strictly O(dirty = 3 out of 120), and must produce
        // bit-exact canonical hashes matching full uncached recomputation.
        for _ in 0..8 {
            engine.step(InputState::default()).unwrap();
            let world = engine.world();
            assert!(
                !world.tick_dirty.curr_hash_needs_ecs_scan(),
                "TypedQuery<Write<T>> must not set curr_hash_needs_ecs_scan"
            );
            assert!(
                !world.tick_dirty.prev_hash_needs_ecs_scan(),
                "TypedQuery<Write<T>> must not set prev_hash_needs_ecs_scan"
            );
            assert_eq!(
                world.tick_dirty.prev_hash_dirty_handles().len(),
                3,
                "only the 3 SparseTag entities should be dirty, not all 120"
            );
            let dirty_stats = engine.last_tick_dirty_stats();
            assert_eq!(dirty_stats.dirty_entities, 3);
            assert_eq!(dirty_stats.dirty_components, 6); // 2 writes per step on each of the 3 SparseTag entities
            assert_eq!(dirty_stats.entity_count, 120);

            assert_eq!(
                engine.state_hash().unwrap(),
                crate::canonical_hash::state::hash_uncached(&engine).unwrap()
            );
            assert_eq!(
                engine.fast_state_hash().unwrap(),
                crate::canonical_hash::state::fast_hash_uncached(&engine).unwrap()
            );
        }

        // Also verify Periodic policy (`TickDirty::compute_dirty_values`) stays strictly O(dirty = 3).
        engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert!(!engine.world().tick_dirty.curr_hash_needs_ecs_scan());
        assert!(!engine.world().tick_dirty.prev_hash_needs_ecs_scan());
        let periodic_stats = engine.last_tick_dirty_stats();
        assert_eq!(periodic_stats.dirty_entities, 3);
        assert_eq!(periodic_stats.dirty_components, 3);
        assert_eq!(engine.last_component_check().components, 3);

        // Verify mid-iteration callback error still marks the mutated handle dirty without
        // falling back to an ECS scan, and keeps canonical_hash bit-exact.
        let mut q = TypedQuery::<Write<SparseTag>>::new();
        let err = q.for_each(&mut engine.world, |_, s| {
            s.0 += 999;
            Err("stop after row 0".into())
        });
        assert!(err.is_err());
        assert!(!engine.world().tick_dirty.curr_hash_needs_ecs_scan());
        assert_eq!(engine.world().tick_dirty.curr_hash_dirty_handles().len(), 1);
        assert_eq!(
            engine.state_hash().unwrap(),
            crate::canonical_hash::state::hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            crate::canonical_hash::state::fast_hash_uncached(&engine).unwrap()
        );

        // Verify invalid write through TypedQuery<Write<Transform>> is still caught immediately
        // by WorldValidationCache's O(dirty) path under ValidationPolicy::Full.
        let mut b_invalid = EngineBuilder::new();
        register_tags(&mut b_invalid);
        b_invalid
            .add_system(SystemDescriptor::new("typed.write.nan"), |world, ctx| {
                if ctx.tick == 2 {
                    world.for_each_cached_typed::<(Write<Transform>, Read<SparseTag>), ()>(
                        |_, (t, _)| {
                            t.translation[0] = f32::NAN;
                            Ok(())
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let mut entities = BTreeMap::new();
        for i in 0..40 {
            entities.insert(uuid(i), make_entity(i, false, i == 5, false));
        }
        let mut eng_invalid = b_invalid
            .build(
                Scene {
                    schema_version: 1,
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    label: "typed-write-nan".into(),
                    entities,
                },
                17,
            )
            .unwrap();
        eng_invalid
            .set_validation_policy(ValidationPolicy::Full)
            .unwrap();
        eng_invalid.step(InputState::default()).unwrap();
        eng_invalid.step(InputState::default()).unwrap();
        assert!(
            eng_invalid.step(InputState::default()).is_err(),
            "WorldValidationCache O(dirty) path must immediately reject NaN written via TypedQuery<Write<Transform>>"
        );
    }

    #[test]
    fn partial_invalidation_and_structural_presentation_patch_preserve_unaffected_slices() {
        let mut b = EngineBuilder::new();
        register_tags(&mut b);
        b.add_plugin(crate::entity_pools::EntityPoolsPlugin)
            .unwrap();

        let mut entities = BTreeMap::new();
        for i in 0..80 {
            entities.insert(
                uuid(i * 2 + 10),
                make_entity(i, i % 2 == 0, i % 10 == 0, i % 15 == 0),
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000001".into(),
            label: "partial-invalidation".into(),
            entities,
        };
        let mut engine = b.build(scene, 55).unwrap();
        let pool_id = engine
            .world
            .create_entity_pool(vec![BTreeMap::from([(
                uuid(5),
                make_entity(500, false, true, false),
            )])])
            .unwrap();
        engine.step(InputState::default()).unwrap();

        // Warm all 4 component caches.
        let dense_count = engine.world.iter::<DenseTag>().count();
        let extra_count = engine.world.iter::<ExtraTag>().count();
        let sparse_count = engine.world.iter::<SparseTag>().count();
        let tf_count = engine.world.iter::<Transform>().count();
        let stats0 = ArchetypeOrderIndex::stats(&engine.world.archetype_order_index);

        // 1. Spawn 1 entity with ONLY Transform + SparseTag -> DenseTag & ExtraTag stay cached!
        engine
            .world
            .spawn(&uuid(51), make_entity(501, false, true, false))
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world.iter::<DenseTag>().count(), dense_count);
        assert_eq!(engine.world.iter::<ExtraTag>().count(), extra_count);
        assert_eq!(engine.world.iter::<SparseTag>().count(), sparse_count + 1);
        assert_eq!(engine.world.iter::<Transform>().count(), tf_count + 1);
        let stats1 = ArchetypeOrderIndex::stats(&engine.world.archetype_order_index);
        assert_eq!(stats1.epoch_resets, stats0.epoch_resets);
        assert_eq!(stats1.component_builds, stats0.component_builds + 2); // Transform + SparseTag only!

        // 2. Despawn that entity -> DenseTag & ExtraTag STILL stay cached!
        engine.world.despawn(&uuid(51)).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world.iter::<DenseTag>().count(), dense_count);
        assert_eq!(engine.world.iter::<ExtraTag>().count(), extra_count);
        assert_eq!(engine.world.iter::<SparseTag>().count(), sparse_count);
        let stats2 = ArchetypeOrderIndex::stats(&engine.world.archetype_order_index);
        assert_eq!(stats2.epoch_resets, stats0.epoch_resets);

        // 3. Reparent -> ZERO component slices rebuilt!
        engine.world.set_parent(&uuid(12), Some(&uuid(10))).unwrap();
        engine.step(InputState::default()).unwrap();
        let builds_before_reparent_read =
            ArchetypeOrderIndex::stats(&engine.world.archetype_order_index).component_builds;
        assert_eq!(engine.world.iter::<DenseTag>().count(), dense_count);
        assert_eq!(engine.world.iter::<ExtraTag>().count(), extra_count);
        assert_eq!(engine.world.iter::<SparseTag>().count(), sparse_count);
        assert_eq!(
            ArchetypeOrderIndex::stats(&engine.world.archetype_order_index).component_builds,
            builds_before_reparent_read
        );

        // 4. Entity pool acquire & return -> DenseTag & ExtraTag stay cached!
        let lease = engine
            .world
            .acquire_entity_pool(&pool_id)
            .unwrap()
            .expect("slot available");
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world.iter::<DenseTag>().count(), dense_count);
        assert_eq!(engine.world.iter::<ExtraTag>().count(), extra_count);
        assert_eq!(engine.world.iter::<SparseTag>().count(), sparse_count + 1);
        engine.world.return_entity_pool(&lease).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world.iter::<DenseTag>().count(), dense_count);
        assert_eq!(engine.world.iter::<ExtraTag>().count(), extra_count);
        assert_eq!(engine.world.iter::<SparseTag>().count(), sparse_count);
        let stats_final = ArchetypeOrderIndex::stats(&engine.world.archetype_order_index);
        assert_eq!(stats_final.epoch_resets, stats0.epoch_resets);
    }
}
