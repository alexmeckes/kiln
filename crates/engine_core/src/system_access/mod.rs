//! Opt-in typed access boundaries for serial gameplay callbacks.
//!
//! A checked callback cannot obtain the underlying world. Access failures latch
//! even when the callback ignores a Result. This is an API contract for trusted
//! Rust, not a sandbox for globals, unsafe code or interior-mutability tricks.

mod access;
#[cfg(test)]
mod stage_plan_tests;
#[cfg(test)]
mod tests_waves;
mod waves;

pub use access::{ReadWorld, SystemWorld};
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

type StagedWrite = Box<dyn FnOnce(&mut EngineWorld) -> Result<(), String> + Send>;

/// Owned, `'static` per-system output returned by a parallel wave worker and committed
/// on `&mut EngineWorld` after the parallel wave joins.
#[derive(Default)]
pub(crate) struct ParallelOutput {
    writes: Vec<StagedWrite>,
    commands: ParallelCommandBuffer,
}

impl ParallelOutput {
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.writes.is_empty() && self.commands.is_empty()
    }

    pub(crate) fn apply_writes(&mut self, world: &mut EngineWorld) -> Result<(), String> {
        for write in self.writes.drain(..) {
            write(world)?;
        }
        Ok(())
    }

    pub(crate) fn apply_all_in_place(&mut self, world: &mut EngineWorld) -> Result<(), String> {
        self.apply_writes(world)?;
        self.commands.apply_in_place(world)
    }

    pub(crate) fn clear_and_cap(&mut self) {
        self.writes.clear();
        if self.writes.capacity() > MAX_PARALLEL_WRITES_CAP {
            self.writes.shrink_to_fit();
        }
        self.commands
            .clear_and_cap(MAX_PARALLEL_COMMANDS_CAP, MAX_PARALLEL_EVENTS_CAP);
    }

    #[cfg(test)]
    pub(crate) fn capacities(&self) -> (usize, usize, usize) {
        (
            self.writes.capacity(),
            self.commands.commands.capacity(),
            self.commands.events.capacity(),
        )
    }
}

/// Disjoint, access-checked per-system write buffer populated by a [`ParallelWriteSystemFn`].
///
/// Every staged component or resource mutation is checked immediately against the system's
/// declared `writes` in [`SystemDescriptor`] (latching violations even if the callback ignores
/// `Err`), requires zero `unsafe`, and is committed onto `&mut EngineWorld` in strict ascending
/// registration order after the parallel wave joins.
pub struct ParallelWriteBuffer<'a> {
    registry: &'a Registry,
    descriptor: &'a SystemDescriptor,
    access: &'a AccessIndex,
    writes: Vec<StagedWrite>,
    commands: ParallelCommandBuffer,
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
            writes: output.writes,
            commands: output.commands,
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

    pub fn is_empty(&self) -> bool {
        self.writes.is_empty() && self.commands.is_empty()
    }

    pub fn write_count(&self) -> usize {
        self.writes.len()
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
        self.permit_component_write::<T>()?;
        let entity_id = id.into();
        self.writes.push(Box::new(move |world: &mut EngineWorld| {
            world.insert(&entity_id, value)
        }));
        Ok(())
    }

    /// Stage a fast handle-based component update/insert (enforces declared `writes` immediately).
    ///
    /// Commits in-place via [`EngineWorld::get_mut_by_handle`] when `T` is already present
    /// (zero UUID `String` allocation, zero UUID parse, zero `check_insert_wire` serialization;
    /// step-end validation validates dirty writes once), falling back to
    /// [`EngineWorld::insert_by_handle`] when absent.
    pub fn set_by_handle<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        handle: EntityHandle,
        value: T,
    ) -> Result<(), String> {
        self.permit_component_write::<T>()?;
        self.writes.push(Box::new(move |world: &mut EngineWorld| {
            if let Some(slot) = world.get_mut_by_handle::<T>(handle) {
                *slot = value;
                Ok(())
            } else {
                world.insert_by_handle(handle, value)
            }
        }));
        Ok(())
    }

    /// Stage a batch of typed component inserts/updates in one checked closure, avoiding
    /// per-entity permission lookups and per-entity heap boxes on multi-entity systems.
    pub fn set_components<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        entries: Vec<(String, T)>,
    ) -> Result<(), String> {
        self.permit_component_write::<T>()?;
        if entries.is_empty() {
            return Ok(());
        }
        self.writes.push(Box::new(move |world: &mut EngineWorld| {
            for (entity_id, value) in entries {
                world.insert(&entity_id, value)?;
            }
            Ok(())
        }));
        Ok(())
    }

    /// Stage a batch of handle-based component updates/inserts in one checked closure, avoiding
    /// per-entity permission lookups, per-entity heap boxes, UUID `String` allocations, and
    /// `check_insert_wire` walks on existing components.
    pub fn set_components_by_handle<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        entries: Vec<(EntityHandle, T)>,
    ) -> Result<(), String> {
        self.permit_component_write::<T>()?;
        if entries.is_empty() {
            return Ok(());
        }
        self.writes.push(Box::new(move |world: &mut EngineWorld| {
            for (handle, value) in entries {
                if let Some(slot) = world.get_mut_by_handle::<T>(handle) {
                    *slot = value;
                } else {
                    world.insert_by_handle(handle, value)?;
                }
            }
            Ok(())
        }));
        Ok(())
    }

    /// Stage a typed component removal for `id` (enforces declared `writes` immediately).
    pub fn remove_component<T: Component>(&mut self, id: impl Into<String>) -> Result<(), String> {
        self.permit_component_write::<T>()?;
        let entity_id = id.into();
        self.writes.push(Box::new(move |world: &mut EngineWorld| {
            world.remove_component::<T>(&entity_id)?;
            Ok(())
        }));
        Ok(())
    }

    /// Stage a typed resource replacement (enforces declared `writes` immediately).
    pub fn set_resource<T: Send + Sync + 'static>(&mut self, value: T) -> Result<(), String> {
        let resource_name = self.permit_resource_write::<T>()?;
        self.writes.push(Box::new(move |world: &mut EngineWorld| {
            let slot = world
                .resource_mut::<T>()
                .ok_or_else(|| format!("Resource {resource_name} is not initialized in world"))?;
            *slot = value;
            Ok(())
        }));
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
                writes: self.writes,
                commands: self.commands,
            },
        )
    }
}
