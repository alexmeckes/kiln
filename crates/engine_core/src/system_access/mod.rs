//! Opt-in typed access boundaries for serial gameplay callbacks.
//!
//! A checked callback cannot obtain the underlying world. Access failures latch
//! even when the callback ignores a Result. This is an API contract for trusted
//! Rust, not a sandbox for globals, unsafe code or interior-mutability tricks.

mod access;
mod helpers;
#[cfg(test)]
mod stage_plan_tests;
#[cfg(test)]
mod tests_waves;
mod waves;

pub use access::{ReadWorld, SystemWorld};
pub use helpers::{HelperWorld, HelperWorldMut};
pub(crate) use waves::{AccessIndex, descriptor, include_catalog, validate};
pub use waves::{ParallelWave, StagePlan, StagePlanSummary, SystemConflict, SystemMode};

use crate::*;

/// Declares entity identity/hierarchy reads, separately from component values.
pub const ENTITIES: &str = "$entities";
/// Deferred structural queue access, separate from immediate component writes.
pub const COMMANDS: &str = "$commands";
/// Typed resumable computation queue; does not authorize world mutation.
pub const JOBS: &str = "$jobs";
/// Ownership-scope lifecycle. Writes authorize broad cancellation across all
/// registered scoped subsystems, independently of their queue permissions.
pub const SCOPES: &str = "$scopes";
/// Typed scalar bases and scoped modifier contributions. This broad ledger
/// capability grants no direct references to arbitrary components or resources.
pub const VALUES: &str = "$values";
/// Scene-local capacity pools, requests and terminal receipts.
pub const RESERVATIONS: &str = "$reservations";
/// The world's recent [`GameEvent`]s. Reads list them; writes also emit.
pub const EVENTS: &str = "$events";
pub type CheckedSystemFn = fn(&mut SystemWorld<'_>, &TickContext) -> Result<(), String>;
/// Read-only parallel system callback receiving an access-checked immutable world view
/// and a private per-system [`ParallelCommandBuffer`] merged in strict registration order.
pub type ParallelSystemFn =
    fn(&ReadWorld<'_>, &TickContext, &mut ParallelCommandBuffer) -> Result<(), String>;
/// Disjoint-write parallel system callback receiving an access-checked immutable world view
/// and a private per-system [`ParallelWriteBuffer`] whose staged component/resource writes,
/// deferred commands, and events are committed in strict registration order after the wave joins.
pub type ParallelWriteSystemFn =
    fn(&ReadWorld<'_>, &TickContext, &mut ParallelWriteBuffer<'_>) -> Result<(), String>;
/// Fast-path dormancy predicate evaluated on the main thread before dispatching a parallel
/// system into a worker-pool wave. Returning `false` skips dispatch when the system is
/// guaranteed to be a no-op for the current world and tick context (untraced fast path only).
pub type SystemActiveCheckFn = fn(&EngineWorld, &TickContext) -> bool;

#[derive(Clone, Copy)]
pub(crate) enum SystemRunner {
    Trusted(SystemFn),
    Checked(CheckedSystemFn),
    Parallel(ParallelSystemFn, Option<SystemActiveCheckFn>),
    ParallelWrite(ParallelWriteSystemFn, Option<SystemActiveCheckFn>),
}

/// Host-only execution summary for the most recent step's system waves.
/// Never participates in checkpoints, snapshots, catalogs, or state hashes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParallelWaveStats {
    /// Total execution waves evaluated during the most recent step.
    pub waves_executed: usize,
    /// Number of waves that dispatched `>= 2` eligible systems concurrently on `engine_model::parallel`.
    pub parallel_waves_run: usize,
    /// Total individual systems executed concurrently inside parallel waves.
    pub systems_run_in_parallel: usize,
}

enum BufferedCommand {
    Entity {
        owner: deferred_commands::EntityLifetime,
        batch: EntityBatch,
    },
    ScopedEntity {
        scope: scopes::ScopeId,
        batch: EntityBatch,
    },
    Atomic {
        owner: deferred_commands::EntityLifetime,
        batch: crate::atomic_commands::AtomicCommandBatch,
    },
    ScopedAtomic {
        scope: scopes::ScopeId,
        batch: crate::atomic_commands::AtomicCommandBatch,
    },
}

struct BufferedEvent {
    kind: String,
    entity_id: String,
    other_id: Option<String>,
    message: String,
}

/// Disjoint per-system output buffer populated by a [`ParallelSystemFn`].
///
/// Buffered commands and events are replayed onto `&mut EngineWorld` strictly in ascending
/// system registration order after the parallel wave finishes, and are discarded if any
/// earlier system in registration order returned an error.
#[derive(Default)]
pub struct ParallelCommandBuffer {
    commands: Vec<BufferedCommand>,
    events: Vec<BufferedEvent>,
}

impl ParallelCommandBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.events.is_empty()
    }

    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// Buffer a deferred structural entity batch to be admitted in deterministic wave order.
    pub fn defer_entity_batch(
        &mut self,
        owner: deferred_commands::EntityLifetime,
        batch: EntityBatch,
    ) {
        self.commands.push(BufferedCommand::Entity { owner, batch });
    }

    /// Buffer a scoped deferred structural entity batch to be admitted in deterministic wave order.
    pub fn defer_scoped_entity_batch(&mut self, scope: scopes::ScopeId, batch: EntityBatch) {
        self.commands
            .push(BufferedCommand::ScopedEntity { scope, batch });
    }

    /// Buffer a deferred atomic batch to be admitted in deterministic wave order.
    pub fn defer_atomic_batch(
        &mut self,
        owner: deferred_commands::EntityLifetime,
        batch: crate::atomic_commands::AtomicCommandBatch,
    ) {
        self.commands.push(BufferedCommand::Atomic { owner, batch });
    }

    /// Buffer a scoped deferred atomic batch to be admitted in deterministic wave order.
    pub fn defer_scoped_atomic_batch(
        &mut self,
        scope: scopes::ScopeId,
        batch: crate::atomic_commands::AtomicCommandBatch,
    ) {
        self.commands
            .push(BufferedCommand::ScopedAtomic { scope, batch });
    }

    /// Buffer a [`GameEvent`] to be emitted in deterministic wave order.
    pub fn emit(
        &mut self,
        kind: impl Into<String>,
        entity_id: impl Into<String>,
        other_id: Option<String>,
        message: impl Into<String>,
    ) {
        self.events.push(BufferedEvent {
            kind: kind.into(),
            entity_id: entity_id.into(),
            other_id,
            message: message.into(),
        });
    }

    pub(crate) fn apply_in_place(&mut self, world: &mut EngineWorld) -> Result<(), String> {
        for command in self.commands.drain(..) {
            match command {
                BufferedCommand::Entity { owner, batch } => {
                    world.defer_entity_batch(&owner, batch)?;
                }
                BufferedCommand::ScopedEntity { scope, batch } => {
                    world.defer_scoped_entity_batch(&scope, batch)?;
                }
                BufferedCommand::Atomic { owner, batch } => {
                    world.defer_atomic_batch(&owner, batch)?;
                }
                BufferedCommand::ScopedAtomic { scope, batch } => {
                    world.defer_scoped_atomic_batch(&scope, batch)?;
                }
            }
        }
        for event in self.events.drain(..) {
            world.emit(
                &event.kind,
                &event.entity_id,
                event.other_id.as_deref(),
                &event.message,
            );
        }
        Ok(())
    }

    pub(crate) fn clear_and_cap(&mut self, max_commands: usize, max_events: usize) {
        self.commands.clear();
        if self.commands.capacity() > max_commands {
            self.commands.shrink_to_fit();
        }
        self.events.clear();
        if self.events.capacity() > max_events {
            self.events.shrink_to_fit();
        }
    }
}

pub(crate) const MAX_PARALLEL_WRITES_CAP: usize = 4_096;
pub(crate) const MAX_PARALLEL_COMMANDS_CAP: usize = 1_024;
pub(crate) const MAX_PARALLEL_EVENTS_CAP: usize = 1_024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlabKind {
    ComponentHandle,
    ComponentId,
    ComponentRemove,
    Resource,
}

enum StructuralOp {
    Despawn(String),
    SpawnBatch(BTreeMap<String, EntityDef>),
}

#[derive(Clone, Copy)]
enum SlabOp {
    Slab { idx: u16, count: u32 },
    Structural,
}

/// Type-erased per-component or per-resource write slab retained across ticks inside
/// [`ParallelOutput`] so steady-state parallel waves incur zero per-write heap boxes and
/// zero per-tick slab `Vec` allocations.
// Components and resources already implement Sync. Preserve it across type
// erasure so workers can borrow an immutable, unstarted scene. Writing a slab
// still requires exclusive access, and each running engine owns its scratch.
trait TypedWriteSlab: Any + Send + Sync {
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn is_empty(&self) -> bool;
    #[cfg(test)]
    fn capacity(&self) -> usize;
    fn clear_and_cap(&mut self, max_cap: usize);
    fn commit_n(&mut self, world: &mut EngineWorld, count: usize) -> Result<(), String>;
}

struct ComponentHandleSlab<T> {
    entries: Vec<(EntityHandle, T)>,
}

impl<T: Component<Mutability = Mutable> + Serialize + 'static> TypedWriteSlab
    for ComponentHandleSlab<T>
{
    #[inline]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    #[inline]
    fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    fn clear_and_cap(&mut self, max_cap: usize) {
        self.entries.clear();
        if self.entries.capacity() > max_cap {
            self.entries.shrink_to_fit();
        }
    }

    fn commit_n(&mut self, world: &mut EngineWorld, count: usize) -> Result<(), String> {
        let take = count.min(self.entries.len());
        if take == 0 {
            return Ok(());
        }
        world.commit_handle_component_slab::<T>(self.entries.drain(..take))
    }
}

struct ComponentIdSlab<T> {
    entries: Vec<(String, T)>,
}

impl<T: Component<Mutability = Mutable> + Serialize + 'static> TypedWriteSlab
    for ComponentIdSlab<T>
{
    #[inline]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    #[inline]
    fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    fn clear_and_cap(&mut self, max_cap: usize) {
        self.entries.clear();
        if self.entries.capacity() > max_cap {
            self.entries.shrink_to_fit();
        }
    }

    fn commit_n(&mut self, world: &mut EngineWorld, count: usize) -> Result<(), String> {
        let take = count.min(self.entries.len());
        for (entity_id, value) in self.entries.drain(..take) {
            world.insert(&entity_id, value)?;
        }
        Ok(())
    }
}

struct ComponentRemoveSlab<T> {
    entries: Vec<String>,
    _marker: std::marker::PhantomData<fn() -> T>,
}

impl<T: Component + 'static> TypedWriteSlab for ComponentRemoveSlab<T> {
    #[inline]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    #[inline]
    fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    fn clear_and_cap(&mut self, max_cap: usize) {
        self.entries.clear();
        if self.entries.capacity() > max_cap {
            self.entries.shrink_to_fit();
        }
    }

    fn commit_n(&mut self, world: &mut EngineWorld, count: usize) -> Result<(), String> {
        let take = count.min(self.entries.len());
        for entity_id in self.entries.drain(..take) {
            world.remove_component::<T>(&entity_id)?;
        }
        Ok(())
    }
}

struct ResourceWriteSlab<T> {
    resource_name: String,
    values: Vec<T>,
}

impl<T: Send + Sync + 'static> TypedWriteSlab for ResourceWriteSlab<T> {
    #[inline]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    #[cfg(test)]
    #[inline]
    fn capacity(&self) -> usize {
        self.values.capacity()
    }

    fn clear_and_cap(&mut self, max_cap: usize) {
        self.values.clear();
        if self.values.capacity() > max_cap {
            self.values.shrink_to_fit();
        }
    }

    fn commit_n(&mut self, world: &mut EngineWorld, count: usize) -> Result<(), String> {
        let take = count.min(self.values.len());
        for value in self.values.drain(..take) {
            let slot = world.resource_mut::<T>().ok_or_else(|| {
                format!(
                    "Resource {} is not initialized in world",
                    self.resource_name
                )
            })?;
            *slot = value;
        }
        Ok(())
    }
}

struct RetainedSlab {
    ty: TypeId,
    kind: SlabKind,
    slab: Box<dyn TypedWriteSlab>,
}

/// Owned, `'static` per-system output returned by a parallel wave worker and committed
/// on `&mut EngineWorld` after the parallel wave joins.
///
/// Typed write slabs (`ComponentHandleSlab<T>`, `ComponentIdSlab<T>`, `ComponentRemoveSlab<T>`,
/// `ResourceWriteSlab<T>`) are retained across ticks and cleared without deallocating backing
/// `Vec` capacities, eliminating per-tick slab allocations in steady state.
#[derive(Default)]
pub(crate) struct ParallelOutput {
    slabs: Vec<RetainedSlab>,
    ops: Vec<SlabOp>,
    structural: Vec<StructuralOp>,
    staged_write_count: usize,
    commands: ParallelCommandBuffer,
}

impl ParallelOutput {
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.ops.is_empty() && self.commands.is_empty()
    }

    #[inline]
    pub(crate) fn clear_for_run(&mut self) {
        if !self.ops.is_empty() {
            for entry in &mut self.slabs {
                if !entry.slab.is_empty() {
                    entry.slab.clear_and_cap(MAX_PARALLEL_WRITES_CAP);
                }
            }
            self.ops.clear();
            self.structural.clear();
            self.staged_write_count = 0;
        }
        self.commands.commands.clear();
        self.commands.events.clear();
    }

    pub(crate) fn apply_writes(&mut self, world: &mut EngineWorld) -> Result<(), String> {
        if self.ops.is_empty() {
            return Ok(());
        }
        let mut structural_drain = self.structural.drain(..);
        for op in self.ops.drain(..) {
            match op {
                SlabOp::Slab { idx, count } => {
                    self.slabs[usize::from(idx)]
                        .slab
                        .commit_n(world, count as usize)?;
                }
                SlabOp::Structural => {
                    if let Some(st) = structural_drain.next() {
                        match st {
                            StructuralOp::Despawn(id) => {
                                world.despawn(&id)?;
                            }
                            StructuralOp::SpawnBatch(entities) => {
                                world.spawn_batch(entities)?;
                            }
                        }
                    }
                }
            }
        }
        drop(structural_drain);
        self.staged_write_count = 0;
        Ok(())
    }

    pub(crate) fn apply_all_in_place(&mut self, world: &mut EngineWorld) -> Result<(), String> {
        self.apply_writes(world)?;
        self.commands.apply_in_place(world)
    }

    pub(crate) fn clear_and_cap(&mut self) {
        for entry in &mut self.slabs {
            entry.slab.clear_and_cap(MAX_PARALLEL_WRITES_CAP);
        }
        self.ops.clear();
        if self.ops.capacity() > MAX_PARALLEL_WRITES_CAP {
            self.ops.shrink_to_fit();
        }
        self.structural.clear();
        if self.structural.capacity() > MAX_PARALLEL_COMMANDS_CAP {
            self.structural.shrink_to_fit();
        }
        self.staged_write_count = 0;
        self.commands
            .clear_and_cap(MAX_PARALLEL_COMMANDS_CAP, MAX_PARALLEL_EVENTS_CAP);
    }

    #[cfg(test)]
    pub(crate) fn reserve_test_writes(&mut self, additional: usize) {
        self.ops.reserve(additional);
    }

    #[cfg(test)]
    pub(crate) fn capacities(&self) -> (usize, usize, usize) {
        let slab_cap: usize = self.slabs.iter().map(|s| s.slab.capacity()).sum();
        (
            slab_cap.max(self.ops.capacity()),
            self.commands.commands.capacity(),
            self.commands.events.capacity(),
        )
    }

    #[cfg(test)]
    pub(crate) fn slab_count(&self) -> usize {
        self.slabs.len()
    }
}

/// Disjoint, access-checked per-system write buffer populated by a [`ParallelWriteSystemFn`].
///
/// Every staged component or resource mutation is checked immediately against the system's
/// declared `writes` in [`SystemDescriptor`] (latching violations even if the callback ignores
/// `Err`), requires zero `unsafe`, stages into retained typed write slabs without per-write
/// heap boxes, and is committed onto `&mut EngineWorld` in strict ascending registration order
/// after the parallel wave joins.
pub struct ParallelWriteBuffer<'a> {
    registry: &'a Registry,
    descriptor: &'a SystemDescriptor,
    access: &'a AccessIndex,
    slabs: Vec<RetainedSlab>,
    ops: Vec<SlabOp>,
    structural: Vec<StructuralOp>,
    staged_write_count: usize,
    commands: ParallelCommandBuffer,
    last_permitted_comp: Option<(TypeId, SlabKind, usize)>,
    violation: Option<String>,
}

impl<'a> ParallelWriteBuffer<'a> {
    fn from_output(
        registry: &'a Registry,
        descriptor: &'a SystemDescriptor,
        access: &'a AccessIndex,
        output: ParallelOutput,
    ) -> Self {
        Self {
            registry,
            descriptor,
            access,
            slabs: output.slabs,
            ops: output.ops,
            structural: output.structural,
            staged_write_count: output.staged_write_count,
            commands: output.commands,
            last_permitted_comp: None,
            violation: None,
        }
    }

    fn denied(&mut self, detail: String) -> Result<(), String> {
        let error = format!("System {} access violation: {detail}", self.descriptor.name);
        self.violation.get_or_insert_with(|| error.clone());
        Err(error)
    }

    fn permit_component_write<T: Component>(&mut self) -> Result<(), String> {
        let Some(name) = self
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
        else {
            return self.denied("unregistered component Rust type".into());
        };
        if self.access.allows(name, true) {
            Ok(())
        } else {
            self.denied(format!("undeclared write of {name}"))
        }
    }

    fn permit_resource_write<T: 'static>(&mut self) -> Result<String, String> {
        let Some(name) = self.registry.resource_names_by_type.get(&TypeId::of::<T>()) else {
            self.denied("unregistered resource Rust type".into())?;
            unreachable!();
        };
        if self.access.allows(name, true) {
            Ok(name.clone())
        } else {
            self.denied(format!("undeclared write of {name}"))?;
            unreachable!();
        }
    }

    #[inline]
    fn record_slab_op(&mut self, slab_idx: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.staged_write_count += count;
        let idx = slab_idx as u16;
        let add = count as u32;
        if let Some(SlabOp::Slab {
            idx: last_idx,
            count: last_count,
        }) = self.ops.last_mut()
            && *last_idx == idx
            && let Some(sum) = last_count.checked_add(add)
        {
            *last_count = sum;
            return;
        }
        self.ops.push(SlabOp::Slab { idx, count: add });
    }

    #[inline]
    fn slab_index_for_component<T: Component>(
        &mut self,
        kind: SlabKind,
        make: impl FnOnce() -> Box<dyn TypedWriteSlab>,
    ) -> Result<usize, String> {
        let ty = TypeId::of::<T>();
        if let Some((cached_ty, cached_kind, cached_idx)) = self.last_permitted_comp
            && cached_ty == ty
            && cached_kind == kind
        {
            return Ok(cached_idx);
        }
        self.permit_component_write::<T>()?;
        let idx = if let Some(pos) = self
            .slabs
            .iter()
            .position(|entry| entry.ty == ty && entry.kind == kind)
        {
            pos
        } else {
            let pos = self.slabs.len();
            self.slabs.push(RetainedSlab {
                ty,
                kind,
                slab: make(),
            });
            pos
        };
        self.last_permitted_comp = Some((ty, kind, idx));
        Ok(idx)
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty() && self.commands.is_empty()
    }

    pub fn write_count(&self) -> usize {
        self.staged_write_count
    }

    pub fn command_count(&self) -> usize {
        self.commands.command_count()
    }

    pub fn event_count(&self) -> usize {
        self.commands.event_count()
    }

    /// Stage a typed component insert/update for `id` (enforces declared `writes` immediately).
    pub fn set_component<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        id: impl Into<String>,
        value: T,
    ) -> Result<(), String> {
        let idx = self.slab_index_for_component::<T>(SlabKind::ComponentId, || {
            Box::new(ComponentIdSlab::<T> {
                entries: Vec::new(),
            })
        })?;
        let slab = self.slabs[idx]
            .slab
            .as_any_mut()
            .downcast_mut::<ComponentIdSlab<T>>()
            .expect("matching ComponentIdSlab");
        slab.entries.push((id.into(), value));
        self.record_slab_op(idx, 1);
        Ok(())
    }

    /// Stage a fast handle-based component update/insert (enforces declared `writes` immediately).
    ///
    /// Appends directly into a retained typed `ComponentHandleSlab<T>` (zero per-write heap box,
    /// zero steady-state `Vec` allocation) and commits via [`EngineWorld::commit_handle_component_slab`]
    /// with hoisted per-type lookups.
    pub fn set_by_handle<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        handle: EntityHandle,
        value: T,
    ) -> Result<(), String> {
        let idx = self.slab_index_for_component::<T>(SlabKind::ComponentHandle, || {
            Box::new(ComponentHandleSlab::<T> {
                entries: Vec::new(),
            })
        })?;
        let slab = self.slabs[idx]
            .slab
            .as_any_mut()
            .downcast_mut::<ComponentHandleSlab<T>>()
            .expect("matching ComponentHandleSlab");
        slab.entries.push((handle, value));
        self.record_slab_op(idx, 1);
        Ok(())
    }

    /// Stage a batch of typed component inserts/updates into the retained typed slab,
    /// avoiding per-entity permission lookups and per-entity heap boxes.
    pub fn set_components<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        entries: Vec<(String, T)>,
    ) -> Result<(), String> {
        let idx = self.slab_index_for_component::<T>(SlabKind::ComponentId, || {
            Box::new(ComponentIdSlab::<T> {
                entries: Vec::new(),
            })
        })?;
        if entries.is_empty() {
            return Ok(());
        }
        let added = entries.len();
        let slab = self.slabs[idx]
            .slab
            .as_any_mut()
            .downcast_mut::<ComponentIdSlab<T>>()
            .expect("matching ComponentIdSlab");
        slab.entries.extend(entries);
        self.record_slab_op(idx, added);
        Ok(())
    }

    /// Stage a batch of handle-based component updates/inserts into the retained typed slab,
    /// avoiding per-entity permission lookups, per-entity heap boxes, UUID `String` allocations,
    /// and per-write `TypeId` HashMap lookups on commit.
    pub fn set_components_by_handle<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        entries: Vec<(EntityHandle, T)>,
    ) -> Result<(), String> {
        self.extend_by_handle(entries)
    }

    /// Stage an iterator of handle-based component updates/inserts directly into the retained
    /// typed slab without allocating an intermediate `Vec`.
    pub fn extend_by_handle<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        entries: impl IntoIterator<Item = (EntityHandle, T)>,
    ) -> Result<(), String> {
        let idx = self.slab_index_for_component::<T>(SlabKind::ComponentHandle, || {
            Box::new(ComponentHandleSlab::<T> {
                entries: Vec::new(),
            })
        })?;
        let slab = self.slabs[idx]
            .slab
            .as_any_mut()
            .downcast_mut::<ComponentHandleSlab<T>>()
            .expect("matching ComponentHandleSlab");
        let before = slab.entries.len();
        slab.entries.extend(entries);
        let added = slab.entries.len() - before;
        self.record_slab_op(idx, added);
        Ok(())
    }

    /// Stage a typed component removal for `id` (enforces declared `writes` immediately).
    pub fn remove_component<T: Component>(&mut self, id: impl Into<String>) -> Result<(), String> {
        let idx = self.slab_index_for_component::<T>(SlabKind::ComponentRemove, || {
            Box::new(ComponentRemoveSlab::<T> {
                entries: Vec::new(),
                _marker: std::marker::PhantomData,
            })
        })?;
        let slab = self.slabs[idx]
            .slab
            .as_any_mut()
            .downcast_mut::<ComponentRemoveSlab<T>>()
            .expect("matching ComponentRemoveSlab");
        slab.entries.push(id.into());
        self.record_slab_op(idx, 1);
        Ok(())
    }

    /// Stage a typed resource replacement (enforces declared `writes` immediately).
    pub fn set_resource<T: Send + Sync + 'static>(&mut self, value: T) -> Result<(), String> {
        let ty = TypeId::of::<T>();
        let idx = if let Some(pos) = self
            .slabs
            .iter()
            .position(|entry| entry.ty == ty && entry.kind == SlabKind::Resource)
        {
            self.permit_resource_write::<T>()?;
            pos
        } else {
            let resource_name = self.permit_resource_write::<T>()?;
            let pos = self.slabs.len();
            self.slabs.push(RetainedSlab {
                ty,
                kind: SlabKind::Resource,
                slab: Box::new(ResourceWriteSlab::<T> {
                    resource_name,
                    values: Vec::new(),
                }),
            });
            pos
        };
        let slab = self.slabs[idx]
            .slab
            .as_any_mut()
            .downcast_mut::<ResourceWriteSlab<T>>()
            .expect("matching ResourceWriteSlab");
        slab.values.push(value);
        self.record_slab_op(idx, 1);
        Ok(())
    }

    /// Stage an entity despawn to be committed in strict registration order at wave end.
    /// Requires declared `$entities` read access.
    pub fn stage_despawn(&mut self, id: impl Into<String>) -> Result<(), String> {
        if !self.access.allows_cap(waves::CAP_ENTITIES, false) {
            return self.denied(format!("undeclared read of {ENTITIES}"));
        }
        self.structural.push(StructuralOp::Despawn(id.into()));
        self.ops.push(SlabOp::Structural);
        self.staged_write_count += 1;
        Ok(())
    }

    /// Stage a batch of entity spawns to be committed in strict registration order at wave end.
    /// Requires declared `$entities` read access.
    pub fn stage_spawn_batch(
        &mut self,
        entities: BTreeMap<String, EntityDef>,
    ) -> Result<(), String> {
        if !self.access.allows_cap(waves::CAP_ENTITIES, false) {
            return self.denied(format!("undeclared read of {ENTITIES}"));
        }
        if entities.is_empty() {
            return Ok(());
        }
        self.structural.push(StructuralOp::SpawnBatch(entities));
        self.ops.push(SlabOp::Structural);
        self.staged_write_count += 1;
        Ok(())
    }

    /// Buffer a deferred structural entity batch to be admitted in deterministic wave order.
    pub fn defer_entity_batch(
        &mut self,
        owner: deferred_commands::EntityLifetime,
        batch: EntityBatch,
    ) {
        self.commands.defer_entity_batch(owner, batch);
    }

    /// Buffer a scoped deferred structural entity batch to be admitted in deterministic wave order.
    pub fn defer_scoped_entity_batch(&mut self, scope: scopes::ScopeId, batch: EntityBatch) {
        self.commands.defer_scoped_entity_batch(scope, batch);
    }

    /// Buffer a deferred atomic batch to be admitted in deterministic wave order.
    pub fn defer_atomic_batch(
        &mut self,
        owner: deferred_commands::EntityLifetime,
        batch: crate::atomic_commands::AtomicCommandBatch,
    ) {
        self.commands.defer_atomic_batch(owner, batch);
    }

    /// Buffer a scoped deferred atomic batch to be admitted in deterministic wave order.
    pub fn defer_scoped_atomic_batch(
        &mut self,
        scope: scopes::ScopeId,
        batch: crate::atomic_commands::AtomicCommandBatch,
    ) {
        self.commands.defer_scoped_atomic_batch(scope, batch);
    }

    /// Buffer a [`GameEvent`] to be emitted in deterministic wave order.
    pub fn emit(
        &mut self,
        kind: impl Into<String>,
        entity_id: impl Into<String>,
        other_id: Option<String>,
        message: impl Into<String>,
    ) {
        self.commands.emit(kind, entity_id, other_id, message);
    }

    fn into_output(self) -> (Option<String>, ParallelOutput) {
        (
            self.violation,
            ParallelOutput {
                slabs: self.slabs,
                ops: self.ops,
                structural: self.structural,
                staged_write_count: self.staged_write_count,
                commands: self.commands,
            },
        )
    }
}
