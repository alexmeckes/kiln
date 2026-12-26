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
    hierarchy: bool,
    mark: fn(&mut EngineWorld, Entity, &str),
}
fn access<T: Component>(write: bool) -> QueryAccess {
    QueryAccess {
        ty: TypeId::of::<T>(),
        write,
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
    fn accesses() -> Vec<QueryAccess>;
}
macro_rules! shared {
    ($marker:ident, $data:ty, $item:ty) => {
        impl<T: Component> sealed::Data for $marker<T> {}
        impl<T: Component> QueryTuple for $marker<T> {
            type Data = $data;
            type Item<'w> = $item;
            fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> {
                item
            }
            fn accesses() -> Vec<QueryAccess> {
                vec![access::<T>(false)]
            }
        }
    };
}
shared!(Read, &'static T, &'w T);
shared!(OptionalRead, Option<&'static T>, Option<&'w T>);
impl<T: Component<Mutability = Mutable>> sealed::Data for Write<T> {}
impl<T: Component<Mutability = Mutable>> QueryTuple for Write<T> {
    type Data = &'static mut T;
    type Item<'w> = &'w mut T;
    fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> {
        item.into_inner()
    }
    fn accesses() -> Vec<QueryAccess> {
        vec![access::<T>(true)]
    }
}
impl<T: Component<Mutability = Mutable>> sealed::Data for OptionalWrite<T> {}
impl<T: Component<Mutability = Mutable>> QueryTuple for OptionalWrite<T> {
    type Data = Option<&'static mut T>;
    type Item<'w> = Option<&'w mut T>;
    fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> {
        item.map(|v| v.into_inner())
    }
    fn accesses() -> Vec<QueryAccess> {
        vec![access::<T>(true)]
    }
}
macro_rules! tuple {
    ($($name:ident:$index:tt),+) => {
        impl<$($name: QueryTuple),+> sealed::Data for ($($name,)+) {}
        impl<$($name: QueryTuple),+> QueryTuple for ($($name,)+) {
            type Data = ($($name::Data,)+);
            type Item<'w> = ($($name::Item<'w>,)+);
            fn project<'w, 's>(item: QueryItem<'w, 's, Self::Data>) -> Self::Item<'w> { ($($name::project(item.$index),)+) }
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
        vec![access::<T>(false)]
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
/// or ECS WorldId replacement; Bevy discovers newly created matching archetypes.
pub struct TypedQuery<Q: QueryTuple, F: QueryExclusions = ()> {
    compiled: Option<Compiled<Q, F>>,
    source: Option<Arc<()>>,
    ecs_id: Option<WorldId>,
    scratch: Vec<(Entity, Option<u128>)>,
    access: Vec<QueryAccess>,
    data_access_count: usize,
}
impl<Q: QueryTuple, F: QueryExclusions> Default for TypedQuery<Q, F> {
    fn default() -> Self {
        let data = Q::accesses();
        let data_access_count = data.len();
        Self {
            compiled: None,
            source: None,
            ecs_id: None,
            scratch: Vec::new(),
            access: data.into_iter().chain(F::accesses()).collect(),
            data_access_count,
        }
    }
}
impl<Q: QueryTuple, F: QueryExclusions> TypedQuery<Q, F> {
    pub fn new() -> Self {
        Self::default()
    }
    fn validate(&self, world: &EngineWorld) -> Result<(), String> {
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
            if !world.registry.component_names_by_type.contains_key(&a.ty) {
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
        }
        self.scratch.clear();
        Ok(usize::from(rebuild))
    }
    /// Visits complete current matches, ordered lexicographically by stable UUID.
    /// Prior row writes remain committed if a callback returns an error.
    pub fn for_each(
        &mut self,
        world: &mut EngineWorld,
        callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        let cache_rebuilds = self.prepare(world)?;
        self.scratch.extend(
            self.compiled
                .as_mut()
                .unwrap()
                .iter(&world.ecs)
                .map(|(entity, identity, _)| (entity, identity.uuid)),
        );
        let report = QueryReport {
            candidates_visited: self.scratch.len(),
            cache_rebuilds,
            ..QueryReport::default()
        };
        self.visit(world, report, callback)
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
                && let Some(meta) = world.entities.get(&id)
            {
                candidates.insert(meta.entity);
            }
        }
        self.scratch.extend(candidates.into_iter().map(|entity| {
            let uuid = world
                .ecs
                .get::<RuntimeEntityId>(entity)
                .and_then(|r| r.uuid);
            (entity, uuid)
        }));
        let report = QueryReport {
            candidates_visited: self.scratch.len(),
            cache_rebuilds,
            through_revision: Some(changes.through_revision),
            ..QueryReport::default()
        };
        self.visit(world, report, callback)
    }
    fn visit(
        &mut self,
        world: &mut EngineWorld,
        mut report: QueryReport,
        mut callback: impl for<'w> FnMut(&str, Q::Item<'w>) -> Result<(), String>,
    ) -> Result<QueryReport, String> {
        if !world.entities.has_custom_ids() {
            self.scratch
                .sort_unstable_by_key(|&(_, uuid)| uuid.unwrap_or(u128::MAX));
        } else {
            self.scratch.sort_unstable_by(|a, b| match (a.1, b.1) {
                (Some(ua), Some(ub)) => ua.cmp(&ub),
                _ => world
                    .ecs
                    .get::<RuntimeEntityId>(a.0)
                    .unwrap()
                    .id
                    .cmp(&world.ecs.get::<RuntimeEntityId>(b.0).unwrap().id),
            });
        }
        let compiled = self.compiled.as_mut().unwrap();
        let has_write = self.access.iter().any(|a| a.write);
        if has_write && !self.scratch.is_empty() {
            world.tick_dirty.mark_hash_needs_ecs_scan();
            for a in &self.access {
                if a.write {
                    world.bump_component_epoch_by_type(a.ty);
                }
            }
        }
        let track = world.change_tracking_enabled();
        let hierarchy_empty = world.hierarchy_cache_is_empty();
        let need_mark = self
            .access
            .iter()
            .any(|a| a.write && (track || (a.hierarchy && !hierarchy_empty)));
        for &(entity, _) in &self.scratch {
            if need_mark {
                // Membership preflight is read-only; rejected candidates create no write records.
                if compiled.get(&world.ecs, entity).is_err() {
                    continue;
                }
                let id = world.ecs.get::<RuntimeEntityId>(entity).unwrap().id.clone();
                for a in &self.access {
                    if a.write {
                        (a.mark)(world, entity, &id);
                    }
                }
            }
            let Ok((_, identity, row)) = compiled.get_mut(&mut world.ecs, entity) else {
                continue;
            };
            callback(&identity.id, Q::project(row))?;
            report.rows_visited += 1;
        }
        Ok(report)
    }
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
