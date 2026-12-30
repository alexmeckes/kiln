//! Reusable archetype-selected, stable UUID ordered typed callback queries.
//! Compiled state and scratch storage are transient; journal cursors are explicit.
use crate::*;
use bevy_ecs::{
    query::{QueryData, QueryFilter, QueryItem, QueryState},
    world::WorldId,
};
use std::marker::PhantomData;

#[derive(Component)]
pub(crate) struct RuntimeEntityId {
    pub(crate) id: Arc<str>,
    pub(crate) uuid: Option<u128>,
    pub(crate) handle: EntityHandle,
}

mod sealed {
    pub trait Data {}
    pub trait Filter {}
}

/// Required shared component.
pub struct Read<T>(PhantomData<T>);
/// Required mutable component. Successful row access conservatively records a write.
pub struct Write<T>(PhantomData<T>);
/// Optional shared component; absence does not prevent a row matching.
pub struct OptionalRead<T>(PhantomData<T>);
/// Optional mutable component; only present values are recorded as writes.
pub struct OptionalWrite<T>(PhantomData<T>);
/// Exclude entities carrying this component. Membership requires read permission.
pub struct Exclude<T>(PhantomData<T>);

#[doc(hidden)]
pub struct QueryAccess {
    ty: TypeId,
    write: bool,
    optional: bool,
    hierarchy: bool,
    mark: fn(&mut EngineWorld, Entity, &str),
}
fn access<T: Component>(write: bool, optional: bool) -> QueryAccess {
    QueryAccess {
        ty: TypeId::of::<T>(),
        write,
        optional,
        hierarchy: EngineWorld::is_hierarchy_component::<T>(),
        mark: mark_write::<T>,
    }
}
fn mark_write<T: Component>(world: &mut EngineWorld, entity: Entity, id: &str) {
    let need_invalidate =
        EngineWorld::is_hierarchy_component::<T>() && !world.hierarchy_cache_is_empty();
    let track = world.change_tracking_enabled();
    if !need_invalidate && !track {
        return;
    }
    if world.ecs.get::<T>(entity).is_none() {
        return;
    }
    if need_invalidate {
        world.invalidate_hierarchy_component_for::<T>(id, entity);
    }
    if track
        && let Some(name) = world
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
            .cloned()
    {
        world.record_component_change(
            id,
            &name,
            change_tracking::ChangeKind::ComponentChanged {
                component: name.clone(),
            },
        );
    }
}

/// Sealed data contract. Use a tuple of one through four Read/Write/Optional markers.
/// Callback references cannot outlive their row or expose the underlying ECS.
pub trait QueryTuple: sealed::Data {
    #[doc(hidden)]
    type Data: QueryData + 'static;
    type Item<'w>;
    #[doc(hidden)]
    fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w>;
    #[doc(hidden)]
    fn present_write_count<'w, 's>(item: &QueryItem<'w, 's, Self::Data>) -> u32;
    #[doc(hidden)]
    fn accesses() -> Vec<QueryAccess>;
}
macro_rules! shared {
    ($marker:ident, $data:ty, $item:ty, $optional:expr) => {
        impl<T: Component> sealed::Data for $marker<T> {}
        impl<T: Component> QueryTuple for $marker<T> {
            type Data = $data;
            type Item<'w> = $item;
            #[inline]
            fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> {
                item
            }
            #[inline]
            fn present_write_count<'w, 's>(_item: &QueryItem<'w, 's, Self::Data>) -> u32 {
                0
            }
            fn accesses() -> Vec<QueryAccess> {
                vec![access::<T>(false, $optional)]
            }
        }
    };
}
shared!(Read, &'static T, &'w T, false);
shared!(OptionalRead, Option<&'static T>, Option<&'w T>, true);
impl<T: Component<Mutability = Mutable>> sealed::Data for Write<T> {}
impl<T: Component<Mutability = Mutable>> QueryTuple for Write<T> {
    type Data = &'static mut T;
    type Item<'w> = &'w mut T;
    #[inline]
    fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> {
        item.into_inner()
    }
    #[inline]
    fn present_write_count<'w, 's>(_item: &QueryItem<'w, 's, Self::Data>) -> u32 {
        1
    }
    fn accesses() -> Vec<QueryAccess> {
        vec![access::<T>(true, false)]
    }
}
impl<T: Component<Mutability = Mutable>> sealed::Data for OptionalWrite<T> {}
impl<T: Component<Mutability = Mutable>> QueryTuple for OptionalWrite<T> {
    type Data = Option<&'static mut T>;
    type Item<'w> = Option<&'w mut T>;
    #[inline]
    fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> {
        item.map(|v| v.into_inner())
    }
    #[inline]
    fn present_write_count<'w, 's>(item: &QueryItem<'w, 's, Self::Data>) -> u32 {
        u32::from(item.is_some())
    }
    fn accesses() -> Vec<QueryAccess> {
        vec![access::<T>(true, true)]
    }
}
macro_rules! tuple {
    ($($name:ident:$index:tt),+) => {
        impl<$($name: QueryTuple),+> sealed::Data for ($($name,)+) {}
        impl<$($name: QueryTuple),+> QueryTuple for ($($name,)+) {
            type Data = ($($name::Data,)+);
            type Item<'w> = ($($name::Item<'w>,)+);
            #[inline]
            fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> { ($($name::project(item.$index),)+) }
            #[inline]
            fn present_write_count<'w, 's>(item: &QueryItem<'w, 's, Self::Data>) -> u32 { 0 $(+ $name::present_write_count(&item.$index))+ }
            fn accesses() -> Vec<QueryAccess> { let mut result = Vec::new(); $(result.extend($name::accesses());)+ result }
        }
    };
}
tuple!(A:0);
tuple!(A:0, B:1);
tuple!(A:0, B:1, C:2);
tuple!(A:0, B:1, C:2, D:3);

/// Sealed exclusion contract: `()`, `Exclude<T>`, or a tuple of up to four exclusions.
pub trait QueryExclusions: sealed::Filter {
    #[doc(hidden)]
    type Filter: QueryFilter + 'static;
    #[doc(hidden)]
    fn accesses() -> Vec<QueryAccess>;
}
impl sealed::Filter for () {}
impl QueryExclusions for () {
    type Filter = ();
    fn accesses() -> Vec<QueryAccess> {
        vec![]
    }
}
impl<T: Component> sealed::Filter for Exclude<T> {}
impl<T: Component> QueryExclusions for Exclude<T> {
    type Filter = bevy_ecs::query::Without<T>;
    fn accesses() -> Vec<QueryAccess> {
        vec![access::<T>(false, false)]
    }
}
macro_rules! exclusions {
    ($($name:ident),+) => {
        impl<$($name: QueryExclusions),+> sealed::Filter for ($($name,)+) {}
        impl<$($name: QueryExclusions),+> QueryExclusions for ($($name,)+) {
            type Filter = ($($name::Filter,)+);
            fn accesses() -> Vec<QueryAccess> { let mut result = Vec::new(); $(result.extend($name::accesses());)+ result }
        }
    };
}
exclusions!(A);
exclusions!(A, B);
exclusions!(A, B, C);
exclusions!(A, B, C, D);

type Compiled<Q, F> = QueryState<
    (Entity, &'static RuntimeEntityId, <Q as QueryTuple>::Data),
    <F as QueryExclusions>::Filter,
>;

/// Per-call diagnostic work, excluded from snapshots and checkpoints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryReport {
    /// Full query: matching archetype rows. Changed query: distinct live changed entities tested.
    pub candidates_visited: usize,
    pub rows_visited: usize,
    pub cache_rebuilds: usize,
    /// Explicit acknowledgment boundary for changed-only queries. Never advanced internally.
    pub through_revision: Option<u64>,
}

/// Retain this outside authoritative saved resources. Rebuilds on source identity
/// or ECS WorldId replacement; Bevy discovers newly created matching archetypes, and
/// canonical UUID ordering is cached per `topology_epoch` to avoid per-call sorting.
pub struct TypedQuery<Q: QueryTuple, F: QueryExclusions = ()> {
    compiled: Option<Compiled<Q, F>>,
    source: Option<Arc<()>>,
    ecs_id: Option<WorldId>,
    cached_shared_order: Option<crate::archetype_index::OrderedEntitySlice>,
    cached_owned_order: Vec<(EntityHandle, Entity)>,
    cached_order_valid: bool,
    cached_order_is_shared: bool,
    cached_topology_epoch: u64,
    cached_world_swap_epoch: u64,
    cached_archetype_count: usize,
    cached_entity_count: usize,
    sort_scratch: Vec<(EntityHandle, Entity, Option<u128>)>,
    changed_scratch: Vec<(EntityHandle, Entity)>,
    access: Vec<QueryAccess>,
    data_access_count: usize,
    #[cfg(test)]
    order_rebuilds: u64,
}
impl<Q: QueryTuple, F: QueryExclusions> Default for TypedQuery<Q, F> {
    fn default() -> Self {
        let data = Q::accesses();
        let data_access_count = data.len();
        Self {
            compiled: None,
            source: None,
            ecs_id: None,
            cached_shared_order: None,
            cached_owned_order: Vec::new(),
            cached_order_valid: false,
            cached_order_is_shared: false,
            cached_topology_epoch: 0,
            cached_world_swap_epoch: 0,
            cached_archetype_count: 0,
            cached_entity_count: 0,
            sort_scratch: Vec::new(),
            changed_scratch: Vec::new(),
            access: data.into_iter().chain(F::accesses()).collect(),
            data_access_count,
            #[cfg(test)]
            order_rebuilds: 0,
        }
    }
}
impl<Q: QueryTuple, F: QueryExclusions> TypedQuery<Q, F> {
    pub fn new() -> Self {
        Self::default()
    }
    #[cfg(test)]
    pub(crate) fn order_rebuilds(&self) -> u64 {
        self.order_rebuilds
    }
    /// Resolve the query to stable registered names, including optional terms
    /// and exclusions. This shares the runtime query's admission checks.
    pub fn effects(&self, builder: &EngineBuilder) -> Result<effects::Effects, String> {
        self.validate_registry(&builder.registry)?;
        let mut result = effects::Effects::default();
        for access in &self.access {
            let name = &builder.registry.component_names_by_type[&access.ty];
            if access.write {
                result.write(name);
            } else {
                result.read(name);
            }
        }
        Ok(result)
    }
    fn validate(&self, world: &EngineWorld) -> Result<(), String> {
        self.validate_registry(&world.registry)
    }
    fn validate_registry(&self, registry: &Registry) -> Result<(), String> {
        // Read aliases are safe, but any duplicate involving a write would alias
        // Bevy data. Exclusions overlap safely and do not enter borrowed data.
        if self.access.len() > 16 {
            return Err("Typed query exceeds 16 component terms".into());
        }
        let data = &self.access[..self.data_access_count];
        for (index, a) in data.iter().enumerate() {
            if data[..index]
                .iter()
                .any(|b| a.ty == b.ty && (a.write || b.write))
            {
                return Err("Typed query contains duplicate mutable component access".into());
            }
        }
        for a in &self.access {
            if !registry.component_names_by_type.contains_key(&a.ty) {
                return Err("Typed query references an unregistered component Rust type".into());
            }
        }
        Ok(())
    }
    fn prepare(&mut self, world: &mut EngineWorld) -> Result<usize, String> {
        self.validate(world)?;
        let rebuild = self.ecs_id != Some(world.ecs.id())
            || self
                .source
                .as_ref()
                .is_none_or(|s| !Arc::ptr_eq(s, &world.derived_identity));
        if rebuild {
            self.compiled = Some(QueryState::new(&mut world.ecs));
            self.ecs_id = Some(world.ecs.id());
            self.source = Some(world.derived_identity.clone());
            self.cached_order_valid = false;
            self.cached_shared_order = None;
        }
        Ok(usize::from(rebuild))
    }
    fn refresh_full_order(&mut self, world: &EngineWorld) {
        let topology_epoch = world.topology_epoch();
        let world_swap_epoch = world.world_swap_epoch();
        let archetype_count = world.ecs.archetypes().len();
        let entity_count = world.entities.len();
        if self.cached_order_valid
            && self.cached_topology_epoch == topology_epoch
            && self.cached_world_swap_epoch == world_swap_epoch
            && self.cached_archetype_count == archetype_count
            && self.cached_entity_count == entity_count
        {
            return;
        }
        // Single required component with no exclusions shares the world's `ArchetypeOrderIndex`
        // directly (zero sorting and zero Vec allocation even on a fresh `TypedQuery`).
        if self.access.len() == 1 && self.data_access_count == 1 && !self.access[0].optional {
            self.cached_shared_order = world.cached_component_order_by_type(self.access[0].ty);
            self.cached_order_is_shared = true;
        } else {
            self.cached_shared_order = None;
            self.cached_order_is_shared = false;
            self.sort_scratch.clear();
            self.sort_scratch.extend(
                self.compiled
                    .as_mut()
                    .unwrap()
                    .iter(&world.ecs)
                    .map(|(entity, identity, _)| (identity.handle, entity, identity.uuid)),
            );
            sort_canonical(&mut self.sort_scratch, world);
            self.cached_owned_order.clear();
            self.cached_owned_order.extend(
                self.sort_scratch
                    .iter()
                    .map(|&(handle, entity, _)| (handle, entity)),
            );
        }
        self.cached_topology_epoch = topology_epoch;
        self.cached_world_swap_epoch = world_swap_epoch;
        self.cached_archetype_count = archetype_count;
        self.cached_entity_count = entity_count;
        self.cached_order_valid = true;
        #[cfg(test)]
        {
            self.order_rebuilds += 1;
        }
    }
    /// Visits complete current matches, ordered lexicographically by stable UUID.
    /// Prior row writes remain committed if a callback returns an error.
    pub fn for_each(
        &mut self,
        world: &mut EngineWorld,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let cache_rebuilds = self.prepare(world)?;
        self.refresh_full_order(world);
        let entries: &[(EntityHandle, Entity)] = if self.cached_order_is_shared {
            self.cached_shared_order.as_deref().unwrap_or(&[])
        } else {
            &self.cached_owned_order
        };
        let report = QueryReport {
            candidates_visited: entries.len(),
            cache_rebuilds,
            ..QueryReport::default()
        };
        visit_entries::<Q, F>(
            self.compiled.as_mut().unwrap(),
            &self.access,
            entries,
            world,
            report,
            callback,
        )
    }
    /// Reads an independent checkpoint-owned journal cursor without advancing it.
    /// Rows are live current matches; removed/nonmatching entities remain journal events.
    pub fn for_each_changed(
        &mut self,
        world: &mut EngineWorld,
        cursor: &str,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let changes = world
            .read_change_cursor(cursor)
            .map_err(|e| e.to_string())?;
        self.changed(world, changes, callback)
    }
    /// External observation variant. Reset/overflow errors require an explicit new baseline.
    pub fn for_each_after(
        &mut self,
        world: &mut EngineWorld,
        observation: &change_tracking::ChangeObservation,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let changes = world
            .changes_after(observation)
            .map_err(|e| e.to_string())?;
        self.changed(world, changes, callback)
    }
    fn changed(
        &mut self,
        world: &mut EngineWorld,
        changes: change_tracking::ChangeBatch,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let cache_rebuilds = self.prepare(world)?;
        let names: BTreeSet<_> = self
            .access
            .iter()
            .map(|a| world.registry.component_names_by_type[&a.ty].as_str())
            .collect();
        let mut candidates = BTreeSet::new();
        for record in changes.records {
            use change_tracking::ChangeKind;
            let relevant = match record.change {
                ChangeKind::ComponentAdded { component }
                | ChangeKind::ComponentChanged { component }
                | ChangeKind::ComponentRemoved { component } => names.contains(component.as_str()),
                ChangeKind::EntityAdded | ChangeKind::EntityChanged => true,
                _ => false,
            };
            if relevant
                && let Some(id) = record.entity_id
                && world.entity_generation(&id) == record.generation
                && let Some((handle, entity)) = world.entities.lookup(&id)
            {
                candidates.insert((handle, entity));
            }
        }
        self.sort_scratch.clear();
        self.sort_scratch
            .extend(candidates.into_iter().map(|(handle, entity)| {
                let uuid = world
                    .ecs
                    .get::<RuntimeEntityId>(entity)
                    .and_then(|r| r.uuid);
                (handle, entity, uuid)
            }));
        sort_canonical(&mut self.sort_scratch, world);
        self.changed_scratch.clear();
        self.changed_scratch.extend(
            self.sort_scratch
                .iter()
                .map(|&(handle, entity, _)| (handle, entity)),
        );
        let report = QueryReport {
            candidates_visited: self.changed_scratch.len(),
            cache_rebuilds,
            through_revision: Some(changes.through_revision),
            ..QueryReport::default()
        };
        visit_entries::<Q, F>(
            self.compiled.as_mut().unwrap(),
            &self.access,
            &self.changed_scratch,
            world,
            report,
            callback,
        )
    }
}

fn sort_canonical(scratch: &mut [(EntityHandle, Entity, Option<u128>)], world: &EngineWorld) {
    if scratch.len() <= 1 {
        return;
    }
    if !world.entities.has_custom_ids() {
        scratch.sort_unstable_by_key(|&(_, _, uuid)| uuid.unwrap_or(u128::MAX));
    } else {
        scratch.sort_unstable_by(|a, b| match (a.2, b.2) {
            (Some(ua), Some(ub)) => ua.cmp(&ub),
            _ => world
                .ecs
                .get::<RuntimeEntityId>(a.1)
                .unwrap()
                .id
                .cmp(&world.ecs.get::<RuntimeEntityId>(b.1).unwrap().id),
        });
    }
}

fn visit_entries<Q: QueryTuple, F: QueryExclusions>(
    compiled: &mut Compiled<Q, F>,
    access: &[QueryAccess],
    entries: &[(EntityHandle, Entity)],
    world: &mut EngineWorld,
    mut report: QueryReport,
    mut callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
) -> Result<QueryReport, String> {
    let has_write = access.iter().any(|a| a.write);
    let track = world.change_tracking_enabled();
    let hierarchy_empty = world.hierarchy_cache_is_empty();
    let need_mark = access
        .iter()
        .any(|a| a.write && (track || (a.hierarchy && !hierarchy_empty)));
    let mut write_epoch_flags = 0u8;
    if has_write {
        for a in access {
            if a.write
                && let Some(&flags) = world.registry.component_epoch_flags_by_type.get(&a.ty)
            {
                write_epoch_flags |= flags;
            }
        }
    }
    let tracks_physics_handles = (write_epoch_flags
        & (crate::registry::epoch_flags::PHYSICS3D | crate::registry::epoch_flags::PHYSICS2D))
        != 0;
    let mut bumped_epochs = false;
    for &(handle, entity) in entries {
        if need_mark {
            // Membership preflight is read-only; rejected candidates create no write records.
            if compiled.get(&world.ecs, entity).is_err() {
                continue;
            }
            let id = world.ecs.get::<RuntimeEntityId>(entity).unwrap().id.clone();
            for a in access {
                if a.write {
                    (a.mark)(world, entity, &id);
                }
            }
        }
        let Ok((_, identity, row)) = compiled.get_mut(&mut world.ecs, entity) else {
            continue;
        };
        if has_write {
            let writes = Q::present_write_count(&row);
            if writes > 0 {
                world
                    .tick_dirty
                    .mark_hash_dirty_handle_writes(handle, writes);
                if tracks_physics_handles {
                    world.epochs.bump_component_flags(write_epoch_flags);
                    if (write_epoch_flags & crate::registry::epoch_flags::PHYSICS3D) != 0 {
                        world
                            .physics3d_dirty_log
                            .record(world.epochs.physics3d_mutation, handle);
                    }
                    if (write_epoch_flags & crate::registry::epoch_flags::PHYSICS2D) != 0 {
                        world
                            .physics2d_dirty_log
                            .record(world.epochs.physics2d_mutation, handle);
                    }
                    bumped_epochs = true;
                } else if !bumped_epochs {
                    world.epochs.bump_component_flags(write_epoch_flags);
                    bumped_epochs = true;
                }
            }
        }
        callback(&identity.id, Q::project(row))?;
        report.rows_visited += 1;
    }
    Ok(report)
}

impl system_access::SystemWorld<'_> {
    fn permit_typed_query<Q: QueryTuple, F: QueryExclusions>(
        &self,
        query: &TypedQuery<Q, F>,
    ) -> Result<(), String> {
        if let Err(error) = query.validate(self.world) {
            return self.denied(error);
        }
        for a in &query.access {
            self.permit(&self.world.registry.component_names_by_type[&a.ty], a.write)?;
        }
        Ok(())
    }
    pub fn for_each_typed<Q: QueryTuple, F: QueryExclusions>(
        &mut self,
        query: &mut TypedQuery<Q, F>,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        self.permit_typed_query(query)?;
        query.for_each(self.world, callback)
    }
    pub fn for_each_typed_changed<Q: QueryTuple, F: QueryExclusions>(
        &mut self,
        query: &mut TypedQuery<Q, F>,
        cursor: &str,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        self.permit_typed_query(query)?;
        self.permit(change_tracking::CHANGE_TRACKING, false)?;
        query.for_each_changed(self.world, cursor, callback)
    }
}

/// Maximum independently compiled data/filter combinations retained per world.
pub const MAX_CACHED_TYPED_QUERIES: usize = 64;
#[derive(Default)]
pub(crate) struct QueryCache {
    plans: BTreeMap<TypeId, Option<Box<dyn Any + Send + Sync>>>,
}
impl QueryCache {
    fn get<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &self,
    ) -> Option<&TypedQuery<Q, F>> {
        self.plans
            .get(&TypeId::of::<(Q, F)>())
            .and_then(Option::as_ref)
            .map(|p| p.downcast_ref().expect("private typed query cache key"))
    }
    fn check_capacity(&self) -> Result<(), String> {
        if self.plans.len() >= MAX_CACHED_TYPED_QUERIES {
            Err("Typed query cache exceeds 64 data/filter combinations".into())
        } else {
            Ok(())
        }
    }
    fn take<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
    ) -> Result<Box<TypedQuery<Q, F>>, String> {
        if let Some(slot) = self.plans.get_mut(&TypeId::of::<(Q, F)>()) {
            let query = slot
                .take()
                .ok_or("Typed query cache plan already borrowed")?;
            return query
                .downcast()
                .map_err(|_| "Typed query cache type mismatch".into());
        }
        self.check_capacity()?;
        Ok(Box::new(TypedQuery::new()))
    }
    fn put<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
        query: Box<TypedQuery<Q, F>>,
    ) {
        if let Some(slot) = self.plans.get_mut(&TypeId::of::<(Q, F)>()) {
            *slot = Some(query);
        } else {
            self.plans.insert(TypeId::of::<(Q, F)>(), Some(query));
        }
    }
}
impl EngineWorld {
    /// Uses a transient world-owned plan, suitable for ordinary fn-pointer systems.
    /// Trusted and checked callers share a plan for the same data/filter combination.
    pub fn for_each_cached_typed<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let mut query = self.typed_query_cache.take::<Q, F>()?;
        query.validate(self)?;
        let result = query.for_each(self, callback);
        self.typed_query_cache.put(query);
        result
    }
    pub fn for_each_cached_typed_changed<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
        cursor: &str,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let mut query = self.typed_query_cache.take::<Q, F>()?;
        query.validate(self)?;
        let result = query.for_each_changed(self, cursor, callback);
        self.typed_query_cache.put(query);
        result
    }
}
impl system_access::SystemWorld<'_> {
    fn checked_cached_query<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
        changes: bool,
    ) -> Result<Box<TypedQuery<Q, F>>, String> {
        // Validate access before removing or inserting any cache entry, including
        // when a different checked system warmed this shared plan.
        if let Some(query) = self.world.typed_query_cache.get::<Q, F>() {
            self.permit_typed_query(query)?;
            if changes {
                self.permit(change_tracking::CHANGE_TRACKING, false)?;
            }
            self.world.typed_query_cache.take::<Q, F>()
        } else {
            let query = Box::new(TypedQuery::<Q, F>::new());
            self.permit_typed_query(&query)?;
            if changes {
                self.permit(change_tracking::CHANGE_TRACKING, false)?;
            }
            self.world.typed_query_cache.check_capacity()?;
            Ok(query)
        }
    }
    pub fn for_each_cached_typed<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let mut query = self.checked_cached_query::<Q, F>(false)?;
        let result = query.for_each(self.world, callback);
        self.world.typed_query_cache.put(query);
        result
    }
    pub fn for_each_cached_typed_changed<Q: QueryTuple + 'static, F: QueryExclusions + 'static>(
        &mut self,
        cursor: &str,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let mut query = self.checked_cached_query::<Q, F>(true)?;
        let result = query.for_each_changed(self.world, cursor, callback);
        self.world.typed_query_cache.put(query);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct CacheKey<const N: usize>;

    #[test]
    fn capacity_rejects_new_plans_but_retains_existing_slots() {
        let mut cache = QueryCache::default();
        // Distinct private keys exercise the type-erased storage bound without
        // compiling 64 unrelated Bevy query fetch implementations.
        macro_rules! fill {
            ($($n:literal),*) => { $(cache.plans.insert(TypeId::of::<CacheKey<$n>>(), Some(Box::new(())));)* };
        }
        fill!(
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
            24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45,
            46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62
        );
        cache.put(Box::new(TypedQuery::<Read<Transform>>::new()));
        assert_eq!(cache.plans.len(), MAX_CACHED_TYPED_QUERIES);
        assert!(cache.take::<Read<Shape>, ()>().is_err());
        let query = cache.take::<Read<Transform>, ()>().unwrap();
        assert_eq!(cache.plans.len(), MAX_CACHED_TYPED_QUERIES);
        assert!(cache.get::<Read<Transform>, ()>().is_none());
        cache.put(query);
        assert!(cache.get::<Read<Transform>, ()>().is_some());
        assert_eq!(cache.plans.len(), MAX_CACHED_TYPED_QUERIES);
    }

    #[test]
    fn rejected_trusted_declarations_leave_cache_empty() {
        let mut scene = engine_legacy::sample_scene();
        scene.entities.clear();
        let e = EngineBuilder::new().build(scene, 1).unwrap();
        e.edited_candidate(|w| {
            assert!(
                w.for_each_cached_typed::<(Write<Transform>, Read<Transform>), ()>(|_, _| Ok(()))
                    .is_err()
            );
            assert!(w.typed_query_cache.plans.is_empty());
            Ok(())
        })
        .unwrap();
    }
}
