//! Opt-in typed access boundaries for serial gameplay callbacks.
//!
//! A checked callback cannot obtain the underlying world. Access failures latch
//! even when the callback ignores a Result. This is an API contract for trusted
//! Rust, not a sandbox for globals, unsafe code or interior-mutability tricks.
use crate::*;
use std::cell::RefCell;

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

#[derive(Clone, Copy)]
pub(crate) enum SystemRunner {
    Trusted(SystemFn),
    Checked(CheckedSystemFn),
    Parallel(ParallelSystemFn),
    ParallelWrite(ParallelWriteSystemFn),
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

const CAP_ENTITIES: u8 = 1 << 0;
const CAP_COMMANDS: u8 = 1 << 1;
const CAP_JOBS: u8 = 1 << 2;
const CAP_SCOPES: u8 = 1 << 3;
const CAP_VALUES: u8 = 1 << 4;
const CAP_RESERVATIONS: u8 = 1 << 5;
const CAP_CHANGE_TRACKING: u8 = 1 << 6;

#[inline]
fn capability_bit(name: &str) -> u8 {
    match name {
        ENTITIES => CAP_ENTITIES,
        COMMANDS => CAP_COMMANDS,
        JOBS => CAP_JOBS,
        SCOPES => CAP_SCOPES,
        VALUES => CAP_VALUES,
        RESERVATIONS => CAP_RESERVATIONS,
        change_tracking::CHANGE_TRACKING => CAP_CHANGE_TRACKING,
        _ => 0,
    }
}

/// Precomputed O(1) lookup index for checked systems' declared reads and writes.
/// Derived solely from `SystemDescriptor`; never serialized or included in catalog.
#[derive(Clone, Debug)]
pub(crate) struct AccessIndex {
    cap_read: u8,
    cap_write: u8,
    reads: std::collections::HashSet<String>,
    writes: std::collections::HashSet<String>,
}

impl AccessIndex {
    fn from_descriptor(descriptor: &SystemDescriptor) -> Self {
        let mut cap_read = 0u8;
        let mut cap_write = 0u8;
        let mut reads = std::collections::HashSet::with_capacity(descriptor.reads.len());
        let mut writes = std::collections::HashSet::with_capacity(descriptor.writes.len());
        for name in &descriptor.reads {
            cap_read |= capability_bit(name);
            reads.insert(name.clone());
        }
        for name in &descriptor.writes {
            cap_write |= capability_bit(name);
            writes.insert(name.clone());
        }
        Self {
            cap_read,
            cap_write,
            reads,
            writes,
        }
    }

    #[inline]
    fn allows(&self, name: &str, write: bool) -> bool {
        self.writes.contains(name) || (!write && self.reads.contains(name))
    }

    #[inline]
    fn allows_cap(&self, bit: u8, write: bool) -> bool {
        (self.cap_write & bit) != 0 || (!write && (self.cap_read & bit) != 0)
    }

    /// True iff two checked systems declare a read-write, write-read, or write-write
    /// overlap (including broad `$scopes` write cancellation across scoped subsystems).
    pub(crate) fn conflicts_with(&self, other: &Self) -> bool {
        const SCOPED_SUBSYSTEMS: u8 = CAP_COMMANDS | CAP_JOBS | CAP_VALUES | CAP_RESERVATIONS;
        let self_write_caps = if (self.cap_write & CAP_SCOPES) != 0 {
            self.cap_write | SCOPED_SUBSYSTEMS
        } else {
            self.cap_write
        };
        let other_write_caps = if (other.cap_write & CAP_SCOPES) != 0 {
            other.cap_write | SCOPED_SUBSYSTEMS
        } else {
            other.cap_write
        };
        if (self_write_caps & (other.cap_read | other.cap_write)) != 0
            || (other_write_caps & self.cap_read) != 0
        {
            return true;
        }
        self.writes.iter().any(|name| other.allows(name, false))
            || other.writes.iter().any(|name| self.reads.contains(name))
    }
}

/// Execution mode of a system in a [`StagePlan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemMode {
    Trusted,
    Checked,
    Parallel,
}

/// One deterministic conflict-free wave of systems in a stage execution DAG.
///
/// Systems within a single wave have disjoint write sets, no read-write overlaps,
/// no explicit `before`/`after` ordering edges between them, and no opaque `Trusted`
/// barriers. Indices and names appear in strictly ascending stage order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParallelWave {
    pub system_indices: Vec<usize>,
    pub systems: Vec<String>,
}

/// One pairwise access or barrier conflict between two ordered systems in a stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemConflict {
    pub first: String,
    pub second: String,
    pub targets: Vec<String>,
}

/// Serializable summary of a [`StagePlan`]'s deterministic wave schedule and conflicts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagePlanSummary {
    pub total_systems: usize,
    pub total_waves: usize,
    pub parallel_waves: usize,
    pub max_wave_width: usize,
    pub waves: Vec<ParallelWave>,
    pub conflicts: Vec<SystemConflict>,
}

#[derive(Clone, Debug)]
struct PlannedSystem {
    descriptor: SystemDescriptor,
    mode: SystemMode,
    access: Option<AccessIndex>,
}

/// Deterministic access-conflict and parallel-wave planner for one execution stage
/// (`tick`, `startup`, or `reconcile`).
#[derive(Clone, Debug, Default)]
pub struct StagePlan {
    systems: Vec<PlannedSystem>,
}

impl StagePlan {
    pub fn new() -> Self {
        Self {
            systems: Vec::new(),
        }
    }

    pub fn from_checked(descriptors: &[SystemDescriptor]) -> Self {
        let mut plan = Self::new();
        for descriptor in descriptors {
            plan.push_checked(descriptor.clone());
        }
        plan
    }

    pub fn push_checked(&mut self, descriptor: SystemDescriptor) -> &mut Self {
        let access = AccessIndex::from_descriptor(&descriptor);
        self.systems.push(PlannedSystem {
            descriptor,
            mode: SystemMode::Checked,
            access: Some(access),
        });
        self
    }

    pub fn push_trusted(&mut self, descriptor: SystemDescriptor) -> &mut Self {
        self.systems.push(PlannedSystem {
            descriptor,
            mode: SystemMode::Trusted,
            access: None,
        });
        self
    }

    pub fn push_parallel(&mut self, descriptor: SystemDescriptor) -> &mut Self {
        let access = AccessIndex::from_descriptor(&descriptor);
        self.systems.push(PlannedSystem {
            descriptor,
            mode: SystemMode::Parallel,
            access: Some(access),
        });
        self
    }

    pub(crate) fn from_registered(systems: &[RegisteredSystem]) -> Self {
        Self {
            systems: systems
                .iter()
                .map(|system| match system.run {
                    SystemRunner::Trusted(_) => PlannedSystem {
                        descriptor: system.descriptor.clone(),
                        mode: SystemMode::Trusted,
                        access: None,
                    },
                    SystemRunner::Checked(_) => {
                        PlannedSystem {
                            descriptor: system.descriptor.clone(),
                            mode: SystemMode::Checked,
                            access: Some(system.access.as_deref().cloned().unwrap_or_else(|| {
                                AccessIndex::from_descriptor(&system.descriptor)
                            })),
                        }
                    }
                    SystemRunner::Parallel(_) | SystemRunner::ParallelWrite(_) => {
                        PlannedSystem {
                            descriptor: system.descriptor.clone(),
                            mode: SystemMode::Parallel,
                            access: Some(system.access.as_deref().cloned().unwrap_or_else(|| {
                                AccessIndex::from_descriptor(&system.descriptor)
                            })),
                        }
                    }
                })
                .collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.systems.len()
    }

    pub fn is_empty(&self) -> bool {
        self.systems.is_empty()
    }

    fn has_ordering_or_access_conflict(&self, earlier_idx: usize, later_idx: usize) -> bool {
        let a = &self.systems[earlier_idx];
        let b = &self.systems[later_idx];
        if a.mode == SystemMode::Trusted || b.mode == SystemMode::Trusted {
            return true;
        }
        if a.descriptor
            .before
            .iter()
            .any(|target| target == &b.descriptor.name)
            || b.descriptor
                .after
                .iter()
                .any(|target| target == &a.descriptor.name)
        {
            return true;
        }
        let a_access = a.access.as_ref().expect("Checked system AccessIndex");
        let b_access = b.access.as_ref().expect("Checked system AccessIndex");
        // Parallel systems replay buffered deferred commands onto `$commands` in strict wave
        // order, so they never conflict with each other, but conflict with Checked systems
        // touching `$commands` or `$scopes` writes.
        if (a.mode == SystemMode::Parallel
            && b.mode == SystemMode::Checked
            && (b_access.allows_cap(CAP_COMMANDS, false) || b_access.allows_cap(CAP_SCOPES, true)))
            || (b.mode == SystemMode::Parallel
                && a.mode == SystemMode::Checked
                && (a_access.allows_cap(CAP_COMMANDS, false)
                    || a_access.allows_cap(CAP_SCOPES, true)))
        {
            return true;
        }
        a_access.conflicts_with(b_access)
    }

    /// Return all pairwise declared conflicts in deterministic stage-pair order.
    pub fn conflicts(&self) -> Vec<SystemConflict> {
        let mut conflicts = Vec::new();
        for (i, a) in self.systems.iter().enumerate() {
            for b in &self.systems[i + 1..] {
                let mut targets: BTreeSet<&str> = BTreeSet::new();
                if a.mode == SystemMode::Trusted || b.mode == SystemMode::Trusted {
                    targets.insert("*");
                } else {
                    let a_access = a.access.as_ref().expect("Checked system AccessIndex");
                    let b_access = b.access.as_ref().expect("Checked system AccessIndex");
                    for name in &a.descriptor.writes {
                        if b_access.allows(name, false) {
                            targets.insert(name.as_str());
                        }
                    }
                    for name in &b.descriptor.writes {
                        if a_access.reads.contains(name.as_str()) {
                            targets.insert(name.as_str());
                        }
                    }
                }
                if !targets.is_empty() {
                    conflicts.push(SystemConflict {
                        first: a.descriptor.name.clone(),
                        second: b.descriptor.name.clone(),
                        targets: targets.into_iter().map(str::to_owned).collect(),
                    });
                }
            }
        }
        conflicts
    }

    /// Compute deterministic conflict-free parallel execution waves from `AccessIndex`
    /// and explicit ordering edges (`before` / `after`).
    ///
    /// Every conflicting pair `(i, j)` with `i < j` is placed in strictly ordered waves
    /// (`wave[i] < wave[j]`), opaque `Trusted` systems form full serial barriers, and
    /// systems inside every wave appear in strictly ascending stage order.
    pub fn parallel_waves(&self) -> Vec<ParallelWave> {
        if self.systems.is_empty() {
            return Vec::new();
        }
        let mut assigned_wave = vec![0usize; self.systems.len()];
        let mut waves: Vec<ParallelWave> = Vec::new();
        for j in 0..self.systems.len() {
            let mut min_wave = 0usize;
            for (i, &prior_wave) in assigned_wave.iter().enumerate().take(j) {
                if self.has_ordering_or_access_conflict(i, j) {
                    min_wave = min_wave.max(prior_wave + 1);
                }
            }
            assigned_wave[j] = min_wave;
            if min_wave == waves.len() {
                waves.push(ParallelWave {
                    system_indices: Vec::new(),
                    systems: Vec::new(),
                });
            }
            waves[min_wave].system_indices.push(j);
            waves[min_wave]
                .systems
                .push(self.systems[j].descriptor.name.clone());
        }
        waves
    }

    /// Build a serializable [`StagePlanSummary`] describing wave widths, parallel waves,
    /// and declared access/barrier conflicts for CLI profiling and diagnostics.
    pub fn summary(&self) -> StagePlanSummary {
        let waves = self.parallel_waves();
        let conflicts = self.conflicts();
        let parallel_waves = waves
            .iter()
            .filter(|wave| wave.system_indices.len() >= 2)
            .count();
        let max_wave_width = waves
            .iter()
            .map(|wave| wave.system_indices.len())
            .max()
            .unwrap_or(0);
        StagePlanSummary {
            total_systems: self.systems.len(),
            total_waves: waves.len(),
            parallel_waves,
            max_wave_width,
            waves,
            conflicts,
        }
    }
}

impl RegisteredSystem {
    #[inline]
    pub(crate) fn is_parallel(&self) -> bool {
        matches!(
            self.run,
            SystemRunner::Parallel(_) | SystemRunner::ParallelWrite(_)
        )
    }

    pub(crate) fn invoke_parallel_into(
        &self,
        world: &EngineWorld,
        tick: &TickContext,
        output: &mut ParallelOutput,
    ) -> Result<(), String> {
        output.writes.clear();
        output.commands.commands.clear();
        output.commands.events.clear();
        let access = self
            .access
            .as_deref()
            .expect("Parallel system has precomputed AccessIndex");
        let view = ReadWorld {
            world,
            descriptor: &self.descriptor,
            access,
            violation: RefCell::new(None),
        };
        match self.run {
            SystemRunner::Parallel(run) => {
                let result = run(&view, tick, &mut output.commands);
                match view.violation.into_inner() {
                    Some(error) => Err(error),
                    None => result,
                }
            }
            SystemRunner::ParallelWrite(run) => {
                let reused = std::mem::take(output);
                let mut buffer = ParallelWriteBuffer::from_output(
                    &world.registry,
                    &self.descriptor,
                    access,
                    reused,
                );
                let result = run(&view, tick, &mut buffer);
                let (write_violation, returned) = buffer.into_output();
                *output = returned;
                match view.violation.into_inner().or(write_violation) {
                    Some(error) => Err(error),
                    None => result,
                }
            }
            SystemRunner::Trusted(_) | SystemRunner::Checked(_) => {
                unreachable!("invoke_parallel_into called on non-parallel system");
            }
        }
    }

    pub(crate) fn invoke_with_output(
        &self,
        world: &mut EngineWorld,
        tick: &TickContext,
        output: &mut ParallelOutput,
    ) -> Result<(), String> {
        match self.run {
            SystemRunner::Trusted(_) | SystemRunner::Checked(_) => self.invoke(world, tick),
            SystemRunner::Parallel(_) | SystemRunner::ParallelWrite(_) => {
                let run_result = self.invoke_parallel_into(world, tick, output);
                let final_result = match run_result {
                    Ok(()) => output.apply_all_in_place(world),
                    Err(error) => Err(error),
                };
                output.clear_and_cap();
                final_result
            }
        }
    }

    pub(crate) fn invoke(&self, world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
        match self.run {
            SystemRunner::Trusted(run) => run(world, tick),
            SystemRunner::Checked(run) => {
                let mut view = SystemWorld {
                    world,
                    descriptor: &self.descriptor,
                    access: self
                        .access
                        .as_deref()
                        .expect("Checked system has precomputed AccessIndex"),
                    violation: RefCell::new(None),
                };
                let result = run(&mut view, tick);
                // An ignored access error must not turn a forbidden operation
                // into a successful tick. Existing quarantine semantics apply.
                match view.violation.into_inner() {
                    Some(error) => Err(error),
                    None => result,
                }
            }
            SystemRunner::Parallel(_) | SystemRunner::ParallelWrite(_) => {
                let mut output = ParallelOutput::default();
                self.invoke_with_output(world, tick, &mut output)
            }
        }
    }
}

/// Access-checked immutable world view supplied to [`ParallelSystemFn`] callbacks.
///
/// Enforces declared `reads` via [`AccessIndex`] and latches access violations identically
/// to [`SystemWorld`], while sharing `&EngineWorld` safely across threads on `engine_model::parallel`.
pub struct ReadWorld<'a> {
    world: &'a EngineWorld,
    descriptor: &'a SystemDescriptor,
    access: &'a AccessIndex,
    violation: RefCell<Option<String>>,
}

impl ReadWorld<'_> {
    fn denied<T>(&self, detail: String) -> Result<T, String> {
        let error = format!("System {} access violation: {detail}", self.descriptor.name);
        self.violation.borrow_mut().get_or_insert(error.clone());
        Err(error)
    }

    #[inline]
    fn permit_cap(&self, bit: u8, name: &str) -> Result<(), String> {
        if self.access.allows_cap(bit, false) {
            Ok(())
        } else {
            self.denied(format!("undeclared read of {name}"))
        }
    }

    fn permit(&self, name: &str) -> Result<(), String> {
        if self.access.allows(name, false) {
            Ok(())
        } else {
            self.denied(format!("undeclared read of {name}"))
        }
    }

    fn component<T: Component>(&self) -> Result<(), String> {
        let Some(name) = self
            .world
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
        else {
            return self.denied("unregistered component Rust type".into());
        };
        self.permit(name)
    }

    fn resource_type<T: 'static>(&self) -> Result<(), String> {
        let Some(name) = self
            .world
            .registry
            .resource_names_by_type
            .get(&TypeId::of::<T>())
        else {
            return self.denied("unregistered resource Rust type".into());
        };
        self.permit(name)
    }

    pub fn get<T: Component>(&self, id: &str) -> Result<Option<&T>, String> {
        self.component::<T>()?;
        Ok(self.world.get::<T>(id))
    }

    pub fn query<T: Component>(&self) -> Result<Vec<String>, String> {
        self.component::<T>()?;
        Ok(self.world.query::<T>())
    }

    pub fn query_into<T: Component>(&self, out: &mut Vec<String>) -> Result<(), String> {
        self.component::<T>()?;
        self.world.query_into::<T>(out);
        Ok(())
    }

    pub fn iter<T: Component>(&self) -> Result<impl Iterator<Item = (&str, &T)>, String> {
        self.component::<T>()?;
        Ok(self.world.iter::<T>())
    }

    pub fn iter_pair<A: Component, B: Component>(
        &self,
    ) -> Result<impl Iterator<Item = (&str, &A, &B)>, String> {
        self.component::<A>()?;
        self.component::<B>()?;
        Ok(self.world.iter_pair::<A, B>())
    }

    pub fn resource<T: 'static>(&self) -> Result<Option<&T>, String> {
        self.resource_type::<T>()?;
        Ok(self.world.resource::<T>())
    }

    pub fn ids(&self) -> Result<Vec<String>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.ids())
    }

    pub fn ids_into(&self, out: &mut Vec<String>) -> Result<(), String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        self.world.ids_into(out);
        Ok(())
    }

    pub fn parent(&self, id: &str) -> Result<Option<&str>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.parent(id))
    }

    pub fn entity_generation(&self, id: &str) -> Result<Option<u64>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.entity_generation(id))
    }

    pub fn entity_lifetime(
        &self,
        id: &str,
    ) -> Result<Option<deferred_commands::EntityLifetime>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.entity_lifetime(id))
    }

    pub fn scope_observation(
        &self,
        scope: &scopes::ScopeId,
    ) -> Result<Option<scopes::ScopeObservation>, String> {
        self.permit_cap(CAP_SCOPES, SCOPES)?;
        self.world.scope_observation(scope)
    }

    pub fn reservation_pool(
        &self,
        id: &reservations::ReservationPoolId,
    ) -> Result<Option<reservations::ReservationPoolObservation>, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS)?;
        self.world.reservation_pool(id)
    }

    pub fn reservation_observation(
        &self,
        id: &reservations::ReservationId,
    ) -> Result<Option<reservations::ReservationObservation>, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS)?;
        self.world.reservation_observation(id)
    }

    pub fn reservation_is_held(&self, id: &reservations::ReservationId) -> Result<bool, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS)?;
        self.permit_cap(CAP_SCOPES, SCOPES)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        self.world.reservation_is_held(id)
    }

    pub fn scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<Option<value_modifiers::ScalarValueObservation>, String> {
        self.permit_cap(CAP_VALUES, VALUES)?;
        self.world.scalar_value(id)
    }

    pub fn resolved_scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<Option<f64>, String> {
        self.permit_cap(CAP_VALUES, VALUES)?;
        self.world.resolved_scalar_value(id)
    }

    pub fn observe_atomic_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &self,
    ) -> Result<crate::atomic_commands::AtomicResourceObservation<T>, String> {
        self.resource_type::<T>()?;
        self.world.observe_atomic_resource::<T>()
    }

    pub fn observe_atomic_component<T: Component>(
        &self,
        target: &deferred_commands::EntityLifetime,
    ) -> Result<crate::atomic_commands::AtomicComponentObservation<T>, String> {
        self.component::<T>()?;
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        self.world.observe_atomic_component::<T>(target)
    }

    pub fn pending_deferred_commands(
        &self,
    ) -> Result<Vec<deferred_commands::DeferredCommandId>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS)?;
        Ok(self.world.pending_deferred_commands())
    }

    pub fn deferred_receipt(
        &self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<Option<&deferred_commands::DeferredReceipt>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS)?;
        Ok(self.world.deferred_receipt(id))
    }

    pub fn deferred_receipts(
        &self,
    ) -> Result<impl Iterator<Item = &deferred_commands::DeferredReceipt>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS)?;
        Ok(self.world.deferred_receipts())
    }

    pub fn job_input<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<J::Input>, String> {
        self.permit_cap(CAP_JOBS, JOBS)?;
        self.world.job_input(handle)
    }

    pub fn job_input_identity<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::JobInputIdentity>, String> {
        self.permit_cap(CAP_JOBS, JOBS)?;
        self.world.job_input_identity(handle)
    }

    pub fn job_observation<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::TypedJobObservation<J>>, String> {
        self.permit_cap(CAP_JOBS, JOBS)?;
        self.world.job_observation(handle)
    }

    pub fn read_change_cursor(&self, name: &str) -> Result<change_tracking::ChangeBatch, String> {
        self.permit_cap(CAP_CHANGE_TRACKING, change_tracking::CHANGE_TRACKING)?;
        self.world
            .read_change_cursor(name)
            .map_err(|e| e.to_string())
    }

    pub fn has_component_type<T: Component>(&self) -> bool {
        self.world.has_component_type::<T>()
    }

    pub fn tick(&self) -> u64 {
        self.world.tick()
    }

    pub fn is_entity_active(&self, id: &str) -> Result<bool, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.is_entity_active(id))
    }

    pub fn world_transform(&self, id: &str) -> Result<Transform, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        self.component::<Transform>()?;
        self.world.world_transform(id)
    }

    pub fn world_matrix(&self, id: &str) -> Result<glam::Mat4, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        self.component::<Transform>()?;
        self.world.world_matrix(id)
    }
}

/// Restricted, lifetime-bound world view. Write permission also permits reads.
/// Names resolve through the actual registered Rust type, never caller text.
pub struct SystemWorld<'a> {
    pub(crate) world: &'a mut EngineWorld,
    descriptor: &'a SystemDescriptor,
    access: &'a AccessIndex,
    violation: RefCell<Option<String>>,
}

impl SystemWorld<'_> {
    pub(crate) fn denied<T>(&self, detail: String) -> Result<T, String> {
        let error = format!("System {} access violation: {detail}", self.descriptor.name);
        self.violation.borrow_mut().get_or_insert(error.clone());
        Err(error)
    }

    #[inline]
    fn permit_cap(&self, bit: u8, name: &str, write: bool) -> Result<(), String> {
        if self.access.allows_cap(bit, write) {
            Ok(())
        } else {
            self.denied(format!(
                "undeclared {} of {name}",
                if write { "write" } else { "read" }
            ))
        }
    }

    pub(crate) fn permit(&self, name: &str, write: bool) -> Result<(), String> {
        if self.access.allows(name, write) {
            Ok(())
        } else {
            self.denied(format!(
                "undeclared {} of {name}",
                if write { "write" } else { "read" }
            ))
        }
    }

    fn component<T: Component>(&self, write: bool) -> Result<(), String> {
        let Some(name) = self
            .world
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
        else {
            return self.denied("unregistered component Rust type".into());
        };
        self.permit(name, write)
    }

    fn resource_type<T: 'static>(&self, write: bool) -> Result<(), String> {
        let Some(name) = self
            .world
            .registry
            .resource_names_by_type
            .get(&TypeId::of::<T>())
        else {
            return self.denied("unregistered resource Rust type".into());
        };
        self.permit(name, write)
    }

    pub fn get<T: Component>(&self, id: &str) -> Result<Option<&T>, String> {
        self.component::<T>(false)?;
        Ok(self.world.get::<T>(id))
    }

    pub fn get_mut<T: Component<Mutability = Mutable>>(
        &mut self,
        id: &str,
    ) -> Result<Option<&mut T>, String> {
        self.component::<T>(true)?;
        Ok(self.world.get_mut::<T>(id))
    }

    pub fn query<T: Component>(&self) -> Result<Vec<String>, String> {
        self.component::<T>(false)?;
        Ok(self.world.query::<T>())
    }

    pub fn query_into<T: Component>(&self, out: &mut Vec<String>) -> Result<(), String> {
        self.component::<T>(false)?;
        self.world.query_into::<T>(out);
        Ok(())
    }

    pub fn iter<T: Component>(&self) -> Result<impl Iterator<Item = (&str, &T)>, String> {
        self.component::<T>(false)?;
        Ok(self.world.iter::<T>())
    }

    pub fn insert<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        id: &str,
        value: T,
    ) -> Result<(), String> {
        self.component::<T>(true)?;
        self.world.insert(id, value)
    }

    pub fn remove_component<T: Component>(&mut self, id: &str) -> Result<bool, String> {
        self.component::<T>(true)?;
        self.world.remove_component::<T>(id)
    }

    pub fn resource<T: 'static>(&self) -> Result<Option<&T>, String> {
        self.resource_type::<T>(false)?;
        Ok(self.world.resource::<T>())
    }

    pub fn resource_mut<T: 'static>(&mut self) -> Result<Option<&mut T>, String> {
        self.resource_type::<T>(true)?;
        Ok(self.world.resource_mut::<T>())
    }

    pub fn ids(&self) -> Result<Vec<String>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        Ok(self.world.ids())
    }

    pub fn ids_into(&self, out: &mut Vec<String>) -> Result<(), String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.ids_into(out);
        Ok(())
    }

    pub fn parent(&self, id: &str) -> Result<Option<&str>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        Ok(self.world.parent(id))
    }

    pub fn entity_generation(&self, id: &str) -> Result<Option<u64>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        Ok(self.world.entity_generation(id))
    }

    pub fn entity_lifetime(
        &self,
        id: &str,
    ) -> Result<Option<deferred_commands::EntityLifetime>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        Ok(self.world.entity_lifetime(id))
    }

    /// Create a lifetime-bound scene scope; a parent must have the same owner.
    pub fn create_scope(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        parent: Option<&scopes::ScopeId>,
    ) -> Result<scopes::ScopeId, String> {
        self.permit_cap(CAP_SCOPES, SCOPES, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.create_scope(owner, parent)
    }

    pub fn scope_observation(
        &self,
        scope: &scopes::ScopeId,
    ) -> Result<Option<scopes::ScopeObservation>, String> {
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.world.scope_observation(scope)
    }

    /// This broad capability may cancel deferred commands, computations,
    /// messages, timers and scalar contributions attached to the scope subtree. Their individual queue
    /// permissions are not required and no payload references are exposed.
    pub fn cancel_scope(&mut self, scope: &scopes::ScopeId) -> Result<bool, String> {
        self.permit_cap(CAP_SCOPES, SCOPES, true)?;
        self.world.cancel_scope(scope)
    }

    pub fn release_scope(&mut self, scope: &scopes::ScopeId) -> Result<bool, String> {
        self.permit_cap(CAP_SCOPES, SCOPES, true)?;
        self.world.release_scope(scope)
    }

    pub fn create_reservation_pool(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        capacity: u16,
    ) -> Result<reservations::ReservationPoolId, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.create_reservation_pool(owner, capacity)
    }
    pub fn reservation_pool(
        &self,
        id: &reservations::ReservationPoolId,
    ) -> Result<Option<reservations::ReservationPoolObservation>, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, false)?;
        self.world.reservation_pool(id)
    }
    pub fn remove_reservation_pool(
        &mut self,
        id: &reservations::ReservationPoolId,
    ) -> Result<bool, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, true)?;
        self.world.remove_reservation_pool(id)
    }
    pub fn request_reservation(
        &mut self,
        pool: &reservations::ReservationPoolId,
        scope: &scopes::ScopeId,
        units: u16,
    ) -> Result<reservations::ReservationId, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, true)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.request_reservation(pool, scope, units)
    }
    pub fn reservation_observation(
        &self,
        id: &reservations::ReservationId,
    ) -> Result<Option<reservations::ReservationObservation>, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, false)?;
        self.world.reservation_observation(id)
    }
    pub fn reservation_is_held(&self, id: &reservations::ReservationId) -> Result<bool, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, false)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.reservation_is_held(id)
    }
    pub fn release_reservation(
        &mut self,
        id: &reservations::ReservationId,
    ) -> Result<bool, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, true)?;
        self.world.release_reservation(id)
    }
    pub fn take_reservation_receipt(
        &mut self,
        id: &reservations::ReservationId,
    ) -> Result<Option<reservations::ReservationObservation>, String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, true)?;
        self.world.take_reservation_receipt(id)
    }

    /// Create a scalar owned by an explicitly observed entity incarnation.
    pub fn create_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        base: f64,
    ) -> Result<value_modifiers::ScalarValueId<K>, String> {
        self.permit_cap(CAP_VALUES, VALUES, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.create_scalar_value::<K>(owner, base)
    }

    pub fn scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<Option<value_modifiers::ScalarValueObservation>, String> {
        self.permit_cap(CAP_VALUES, VALUES, false)?;
        self.world.scalar_value(id)
    }

    /// Read the cached resolved scalar without allocating inspection metadata.
    pub fn resolved_scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<Option<f64>, String> {
        self.permit_cap(CAP_VALUES, VALUES, false)?;
        self.world.resolved_scalar_value(id)
    }

    /// Updating an existing base does not borrow or replace its contribution set.
    pub fn set_scalar_base<K: Send + Sync + 'static>(
        &mut self,
        id: &value_modifiers::ScalarValueId<K>,
        base: f64,
    ) -> Result<(), String> {
        self.permit_cap(CAP_VALUES, VALUES, true)?;
        self.world.set_scalar_base(id, base)
    }

    pub fn remove_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<bool, String> {
        self.permit_cap(CAP_VALUES, VALUES, true)?;
        self.world.remove_scalar_value(id)
    }

    /// Capture the scope's source owner separately from the value's target owner.
    /// All permissions preflight before inspecting either binding or admitting work.
    pub fn add_scoped_value_modifier<K: Send + Sync + 'static>(
        &mut self,
        id: &value_modifiers::ScalarValueId<K>,
        scope: &scopes::ScopeId,
        modifier: value_modifiers::ScalarModifier,
    ) -> Result<value_modifiers::ValueModifierId, String> {
        self.permit_cap(CAP_VALUES, VALUES, true)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.add_scoped_value_modifier(id, scope, modifier)
    }

    pub fn remove_value_modifier(
        &mut self,
        id: &value_modifiers::ValueModifierId,
    ) -> Result<bool, String> {
        self.permit_cap(CAP_VALUES, VALUES, true)?;
        self.world.remove_value_modifier(id)
    }

    /// Authorizes a complete structural batch, including validation of the
    /// complete candidate. This capability is broader than component access;
    /// it never grants direct references or immediate structural publication.
    pub fn defer_entity_batch(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        batch: EntityBatch,
    ) -> Result<deferred_commands::DeferredCommandId, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.defer_entity_batch(owner, batch)
    }

    /// Enqueue structural work under an explicitly observed live scope.
    pub fn defer_scoped_entity_batch(
        &mut self,
        scope: &scopes::ScopeId,
        batch: EntityBatch,
    ) -> Result<deferred_commands::DeferredCommandId, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.world.defer_scoped_entity_batch(scope, batch)
    }

    /// Capture the typed value used by an atomic compare-and-exchange.
    pub fn observe_atomic_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &self,
    ) -> Result<crate::atomic_commands::AtomicResourceObservation<T>, String> {
        self.resource_type::<T>(false)?;
        self.world.observe_atomic_resource::<T>()
    }

    pub fn compare_exchange_atomic_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicResourceObservation<T>,
        replacement: T,
    ) -> Result<(), String> {
        self.resource_type::<T>(true)?;
        batch.compare_exchange_resource(self.world, expected, replacement)?;
        Ok(())
    }

    /// Require a captured resource value without publishing a replacement.
    pub fn guard_atomic_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicResourceObservation<T>,
    ) -> Result<(), String> {
        self.resource_type::<T>(false)?;
        batch.guard_resource(self.world, expected)?;
        Ok(())
    }

    pub fn publish_atomic_message<T: messages::Message>(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        value: T,
    ) -> Result<(), String> {
        self.permit(T::NAME, true)?;
        batch.publish_message(self.world, value)?;
        Ok(())
    }

    pub fn guard_atomic_reservation(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        id: &reservations::ReservationId,
    ) -> Result<(), String> {
        self.permit_cap(CAP_RESERVATIONS, RESERVATIONS, false)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        batch.guard_reservation(self.world, id)?;
        Ok(())
    }

    /// Observe one component or its absence on an exact live incarnation.
    pub fn observe_atomic_component<T: Component>(
        &self,
        target: &deferred_commands::EntityLifetime,
    ) -> Result<crate::atomic_commands::AtomicComponentObservation<T>, String> {
        self.component::<T>(false)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.observe_atomic_component::<T>(target)
    }

    /// Require a captured component value or absence without modifying it.
    pub fn guard_atomic_component<T: Component>(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicComponentObservation<T>,
    ) -> Result<(), String> {
        self.component::<T>(false)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        batch.guard_component(self.world, expected)?;
        Ok(())
    }

    pub fn insert_atomic_component<T: Component<Mutability = Mutable> + Serialize>(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicComponentObservation<T>,
        value: T,
    ) -> Result<(), String> {
        self.component::<T>(true)?;
        batch.insert_component(self.world, expected, value)?;
        Ok(())
    }

    pub fn replace_atomic_component<T: Component<Mutability = Mutable> + Serialize>(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicComponentObservation<T>,
        value: T,
    ) -> Result<(), String> {
        self.component::<T>(true)?;
        batch.replace_component(self.world, expected, value)?;
        Ok(())
    }

    pub fn remove_atomic_component<T: Component<Mutability = Mutable>>(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicComponentObservation<T>,
    ) -> Result<(), String> {
        self.component::<T>(true)?;
        batch.remove_component(self.world, expected)?;
        Ok(())
    }

    /// Structural access does not grant writes to resources or message channels.
    /// Check the complete declared effect set before admitting any queued work.
    pub fn defer_atomic_batch(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        batch: crate::atomic_commands::AtomicCommandBatch,
    ) -> Result<deferred_commands::DeferredCommandId, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        for name in batch.required_read_names() {
            self.permit(name, false)?;
        }
        for name in batch.required_write_names() {
            self.permit(name, true)?;
        }
        self.world.defer_atomic_batch(owner, batch)
    }

    pub fn defer_scoped_atomic_batch(
        &mut self,
        scope: &scopes::ScopeId,
        batch: crate::atomic_commands::AtomicCommandBatch,
    ) -> Result<deferred_commands::DeferredCommandId, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        for name in batch.required_read_names() {
            self.permit(name, false)?;
        }
        for name in batch.required_write_names() {
            self.permit(name, true)?;
        }
        self.world.defer_scoped_atomic_batch(scope, batch)
    }

    pub fn pending_deferred_commands(
        &self,
    ) -> Result<Vec<deferred_commands::DeferredCommandId>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, false)?;
        Ok(self.world.pending_deferred_commands())
    }

    pub fn deferred_receipt(
        &self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<Option<&deferred_commands::DeferredReceipt>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, false)?;
        Ok(self.world.deferred_receipt(id))
    }

    pub fn deferred_receipts(
        &self,
    ) -> Result<impl Iterator<Item = &deferred_commands::DeferredReceipt>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, false)?;
        Ok(self.world.deferred_receipts())
    }

    pub fn take_deferred_receipt(
        &mut self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<Option<deferred_commands::DeferredReceipt>, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        Ok(self.world.take_deferred_receipt(id))
    }

    pub fn cancel_deferred_command(
        &mut self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<bool, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        Ok(self.world.cancel_deferred_command(id))
    }

    pub fn cancel_deferred_owned(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
    ) -> Result<usize, String> {
        self.permit_cap(CAP_COMMANDS, COMMANDS, true)?;
        Ok(self.world.cancel_deferred_owned(owner))
    }

    pub fn submit_job<J: jobs::RuntimeJob>(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobHandle<J>, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world.submit_job::<J>(owner, input, progress, options)
    }

    pub fn try_submit_job<J: jobs::RuntimeJob>(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobAdmission<J>, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.world
            .try_submit_job::<J>(owner, input, progress, options)
    }
    pub fn submit_scoped_job<J: jobs::RuntimeJob>(
        &mut self,
        scope: &scopes::ScopeId,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobHandle<J>, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.world
            .submit_scoped_job::<J>(scope, input, progress, options)
    }

    pub fn try_submit_scoped_job<J: jobs::RuntimeJob>(
        &mut self,
        scope: &scopes::ScopeId,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobAdmission<J>, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        self.world
            .try_submit_scoped_job::<J>(scope, input, progress, options)
    }

    pub fn job_input<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<J::Input>, String> {
        self.permit_cap(CAP_JOBS, JOBS, false)?;
        self.world.job_input(handle)
    }
    pub fn job_input_identity<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::JobInputIdentity>, String> {
        self.permit_cap(CAP_JOBS, JOBS, false)?;
        self.world.job_input_identity(handle)
    }

    pub fn replace_job<J: jobs::RuntimeJob>(
        &mut self,
        handle: &jobs::JobHandle<J>,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobHandle<J>, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        if self.world.job_has_scope(handle)? {
            self.permit_cap(CAP_SCOPES, SCOPES, false)?;
        }
        self.world.replace_job(handle, input, progress, options)
    }

    pub fn job_observation<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::TypedJobObservation<J>>, String> {
        self.permit_cap(CAP_JOBS, JOBS, false)?;
        self.world.job_observation(handle)
    }

    pub fn take_job_receipt<J: jobs::RuntimeJob>(
        &mut self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::JobReceipt<J::Output>>, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.world.take_job_receipt(handle)
    }

    pub fn cancel_job<J: jobs::RuntimeJob>(
        &mut self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<bool, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        self.world.cancel_job(handle)
    }

    pub fn cancel_jobs_owned(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
    ) -> Result<usize, String> {
        self.permit_cap(CAP_JOBS, JOBS, true)?;
        Ok(self.world.cancel_jobs_owned(owner))
    }

    /// Named journal cursors are checkpoint state. These operations only move
    /// that consumer's cursor; typed queries never acknowledge it implicitly.
    pub fn subscribe_changes(&mut self, name: &str) -> Result<u64, String> {
        self.permit_cap(CAP_CHANGE_TRACKING, change_tracking::CHANGE_TRACKING, true)?;
        self.world.subscribe_changes(name)
    }

    pub fn read_change_cursor(&self, name: &str) -> Result<change_tracking::ChangeBatch, String> {
        self.permit_cap(CAP_CHANGE_TRACKING, change_tracking::CHANGE_TRACKING, false)?;
        self.world
            .read_change_cursor(name)
            .map_err(|e| e.to_string())
    }

    pub fn acknowledge_changes(&mut self, name: &str, through_revision: u64) -> Result<(), String> {
        self.permit_cap(CAP_CHANGE_TRACKING, change_tracking::CHANGE_TRACKING, true)?;
        self.world
            .acknowledge_changes(name, through_revision)
            .map_err(|e| e.to_string())
    }

    pub fn resync_change_cursor(&mut self, name: &str) -> Result<u64, String> {
        self.permit_cap(CAP_CHANGE_TRACKING, change_tracking::CHANGE_TRACKING, true)?;
        self.world
            .resync_change_cursor(name)
            .map_err(|e| e.to_string())
    }

    pub fn unsubscribe_changes(&mut self, name: &str) -> Result<bool, String> {
        self.permit_cap(CAP_CHANGE_TRACKING, change_tracking::CHANGE_TRACKING, true)?;
        Ok(self.world.unsubscribe_changes(name))
    }

    pub fn world_transform(&self, id: &str) -> Result<Transform, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.component::<Transform>(false)?;
        self.world.world_transform(id)
    }
}

impl EngineBuilder {
    pub fn add_checked_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: CheckedSystemFn,
    ) -> Result<&mut Self, String> {
        add(&mut self.systems, descriptor, run)?;
        Ok(self)
    }

    /// Register a read-only parallel tick system eligible for concurrent wave execution
    /// on [`engine_model::parallel`].
    ///
    /// Its descriptor must declare `reads` only (`writes` must be empty); any deferred
    /// structural commands or events emitted into [`ParallelCommandBuffer`] are replayed
    /// deterministically in strict registration order after the wave joins.
    pub fn add_parallel_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: ParallelSystemFn,
    ) -> Result<&mut Self, String> {
        add_parallel(&mut self.systems, descriptor, run)?;
        Ok(self)
    }

    /// Register a disjoint-write parallel tick system eligible for concurrent wave execution
    /// on [`engine_model::parallel`].
    ///
    /// Its descriptor declares both `reads` and component/resource `writes`. `StagePlan::parallel_waves`
    /// ensures no two systems in the same wave overlap on RAW/WAR/WAW, while each system stages
    /// typed writes into its private [`ParallelWriteBuffer`] (enforced at runtime against `writes`)
    /// which is committed onto `&mut EngineWorld` in strict ascending registration order.
    pub fn add_parallel_write_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: ParallelWriteSystemFn,
    ) -> Result<&mut Self, String> {
        add_parallel_write(&mut self.systems, descriptor, run)?;
        Ok(self)
    }

    pub fn add_checked_startup_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: CheckedSystemFn,
    ) -> Result<&mut Self, String> {
        add(&mut self.startup, descriptor, run)?;
        Ok(self)
    }

    pub fn add_checked_reconcile_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: CheckedSystemFn,
    ) -> Result<&mut Self, String> {
        add(&mut self.reconcile, descriptor, run)?;
        Ok(self)
    }

    /// Declared overlaps, not an execution plan or a proof of thread safety.
    /// Legacy callbacks are opaque barriers; execution remains serial.
    pub fn system_access_plan(&self) -> Result<Value, String> {
        for systems in [&self.systems, &self.startup, &self.reconcile] {
            validate(&self.registry, systems)?;
        }
        Ok(plan(&self.systems, &self.startup, &self.reconcile))
    }

    /// Build a validated, topologically ordered [`system_access::StagePlan`] for the
    /// tick stage, exposing deterministic conflict-free [`system_access::StagePlan::parallel_waves`].
    pub fn tick_stage_plan(&self) -> Result<StagePlan, String> {
        let systems = ordered(self.systems.clone())?;
        validate(&self.registry, &systems)?;
        Ok(StagePlan::from_registered(&systems))
    }

    /// Build a validated, topologically ordered [`system_access::StagePlan`] for the
    /// startup stage.
    pub fn startup_stage_plan(&self) -> Result<StagePlan, String> {
        let systems = ordered(self.startup.clone())?;
        validate(&self.registry, &systems)?;
        Ok(StagePlan::from_registered(&systems))
    }

    /// Build a validated, topologically ordered [`system_access::StagePlan`] for the
    /// reconcile stage.
    pub fn reconcile_stage_plan(&self) -> Result<StagePlan, String> {
        let systems = ordered(self.reconcile.clone())?;
        validate(&self.registry, &systems)?;
        Ok(StagePlan::from_registered(&systems))
    }
}

fn add(
    systems: &mut Vec<RegisteredSystem>,
    descriptor: SystemDescriptor,
    run: CheckedSystemFn,
) -> Result<(), String> {
    if descriptor.name.is_empty()
        || descriptor.name.len() > 128
        || descriptor.name.chars().any(char::is_control)
    {
        return Err("Checked system names require 1..128 printable bytes".into());
    }
    if systems.iter().any(|s| s.descriptor.name == descriptor.name) {
        return Err(format!("Duplicate system {}", descriptor.name));
    }
    let access = Some(Arc::new(AccessIndex::from_descriptor(&descriptor)));
    systems.push(RegisteredSystem {
        descriptor,
        run: SystemRunner::Checked(run),
        access,
    });
    Ok(())
}

fn add_parallel(
    systems: &mut Vec<RegisteredSystem>,
    descriptor: SystemDescriptor,
    run: ParallelSystemFn,
) -> Result<(), String> {
    if descriptor.name.is_empty()
        || descriptor.name.len() > 128
        || descriptor.name.chars().any(char::is_control)
    {
        return Err("Parallel system names require 1..128 printable bytes".into());
    }
    if !descriptor.writes.is_empty() {
        return Err(format!(
            "Parallel system {} must not declare direct writes; use ParallelCommandBuffer or add_parallel_write_system",
            descriptor.name
        ));
    }
    if systems.iter().any(|s| s.descriptor.name == descriptor.name) {
        return Err(format!("Duplicate system {}", descriptor.name));
    }
    let access = Some(Arc::new(AccessIndex::from_descriptor(&descriptor)));
    systems.push(RegisteredSystem {
        descriptor,
        run: SystemRunner::Parallel(run),
        access,
    });
    Ok(())
}

fn add_parallel_write(
    systems: &mut Vec<RegisteredSystem>,
    descriptor: SystemDescriptor,
    run: ParallelWriteSystemFn,
) -> Result<(), String> {
    if descriptor.name.is_empty()
        || descriptor.name.len() > 128
        || descriptor.name.chars().any(char::is_control)
    {
        return Err("Parallel write system names require 1..128 printable bytes".into());
    }
    if let Some(cap) = descriptor
        .writes
        .iter()
        .find(|name| capability_bit(name) != 0)
    {
        return Err(format!(
            "Parallel write system {} cannot declare capability write {cap}; declare component/resource writes and use ParallelWriteBuffer::defer_* for structural commands",
            descriptor.name
        ));
    }
    if systems.iter().any(|s| s.descriptor.name == descriptor.name) {
        return Err(format!("Duplicate system {}", descriptor.name));
    }
    let access = Some(Arc::new(AccessIndex::from_descriptor(&descriptor)));
    systems.push(RegisteredSystem {
        descriptor,
        run: SystemRunner::ParallelWrite(run),
        access,
    });
    Ok(())
}

pub(crate) fn validate(registry: &Registry, systems: &[RegisteredSystem]) -> Result<(), String> {
    for system in systems {
        if matches!(system.run, SystemRunner::Trusted(_)) {
            continue;
        }
        let d = &system.descriptor;
        if matches!(system.run, SystemRunner::Parallel(_)) && !d.writes.is_empty() {
            return Err(format!(
                "Parallel system {} must not declare direct writes",
                d.name
            ));
        }
        if matches!(system.run, SystemRunner::ParallelWrite(_))
            && let Some(cap) = d.writes.iter().find(|name| capability_bit(name) != 0)
        {
            return Err(format!(
                "Parallel write system {} cannot declare capability write {cap}",
                d.name
            ));
        }
        if d.reads.len() + d.writes.len() > 128 {
            return Err(format!("System {} exceeds 128 access declarations", d.name));
        }
        for name in d.reads.iter().chain(&d.writes) {
            if name == RESERVATIONS {
                if !registry.resources.contains_key(reservations::RESERVATIONS) {
                    return Err(format!(
                        "System {} declares {RESERVATIONS} without ReservationsPlugin",
                        d.name
                    ));
                }
                continue;
            }
            if name == VALUES {
                if !value_modifiers::installed(registry) {
                    return Err(format!(
                        "System {} declares {VALUES} without ValueModifiersPlugin",
                        d.name
                    ));
                }
                continue;
            }
            if name == SCOPES {
                if !registry.resources.contains_key(scopes::OWNERSHIP_SCOPES) {
                    return Err(format!(
                        "System {} declares {SCOPES} without OwnershipScopesPlugin",
                        d.name
                    ));
                }
                continue;
            }
            if name == JOBS {
                if registry.runtime_jobs.is_none() {
                    return Err(format!(
                        "System {} declares {JOBS} without RuntimeJobsPlugin",
                        d.name
                    ));
                }
                continue;
            }
            if name == COMMANDS {
                if !registry
                    .resources
                    .get(deferred_commands::DEFERRED_COMMANDS)
                    .is_some_and(|binding| {
                        binding.ty == TypeId::of::<deferred_commands::DeferredCommands>()
                    })
                {
                    return Err(format!(
                        "System {} declares {COMMANDS} without DeferredCommandsPlugin",
                        d.name
                    ));
                }
                continue;
            }
            if name == ENTITIES {
                if d.writes.contains(name) {
                    return Err("Checked entity topology is read-only; declare $commands to queue structural batches".into());
                }
                continue;
            }
            let component = registry.components.contains_key(name);
            let resource = registry.resources.contains_key(name);
            if component == resource {
                return Err(format!(
                    "System {} has unknown or ambiguous access declaration {name}",
                    d.name
                ));
            }
        }
    }
    Ok(())
}

fn stage_plan(systems: &[RegisteredSystem]) -> Value {
    let mut conflicts = Vec::new();
    for (i, a) in systems.iter().enumerate() {
        for b in &systems[i + 1..] {
            let mut targets: BTreeSet<&str> = BTreeSet::new();
            if matches!(a.run, SystemRunner::Trusted(_))
                || matches!(b.run, SystemRunner::Trusted(_))
            {
                targets.insert("*");
            } else {
                let a_access = a.access.as_deref().expect("Checked system AccessIndex");
                let b_access = b.access.as_deref().expect("Checked system AccessIndex");
                for name in &a.descriptor.writes {
                    if b_access.allows(name, false) {
                        targets.insert(name.as_str());
                    }
                }
                for name in &b.descriptor.writes {
                    if a_access.reads.contains(name.as_str()) {
                        targets.insert(name.as_str());
                    }
                }
            }
            if !targets.is_empty() {
                conflicts.push(
                    json!({"first":a.descriptor.name,"second":b.descriptor.name,"targets":targets}),
                );
            }
        }
    }
    json!({
        "systems": systems.iter().map(|s| json!({"name":s.descriptor.name,"mode":match s.run {SystemRunner::Trusted(_)=>"trusted",SystemRunner::Checked(_)=>"checked",SystemRunner::Parallel(_)|SystemRunner::ParallelWrite(_)=>"parallel"}})).collect::<Vec<_>>(),
        "declared_conflicts":conflicts
    })
}

fn plan(
    systems: &[RegisteredSystem],
    startup: &[RegisteredSystem],
    reconcile: &[RegisteredSystem],
) -> Value {
    json!({"version":1,"execution":"serial","scope":"restricted API access, not a Rust sandbox or parallel safety proof", "tick":stage_plan(systems),"startup":stage_plan(startup),"reconcile":stage_plan(reconcile)})
}

pub(crate) fn include_catalog(
    catalog: &mut Value,
    systems: &[RegisteredSystem],
    startup: &[RegisteredSystem],
    reconcile: &[RegisteredSystem],
) {
    if systems
        .iter()
        .chain(startup)
        .chain(reconcile)
        .any(|s| !matches!(s.run, SystemRunner::Trusted(_)))
    {
        catalog["access_declarations"] = json!("per_system");
        catalog["system_access"] = plan(systems, startup, reconcile);
    }
}

pub(crate) fn descriptor(system: &RegisteredSystem) -> Value {
    let mut value =
        serde_json::to_value(&system.descriptor).expect("serializable system descriptor");
    match system.run {
        SystemRunner::Trusted(_) => {}
        SystemRunner::Checked(_) => {
            value["access_enforcement"] = json!("checked");
        }
        SystemRunner::Parallel(_) | SystemRunner::ParallelWrite(_) => {
            value["access_enforcement"] = json!("parallel");
        }
    }
    value
}

#[cfg(test)]
mod stage_plan_tests {
    use super::*;

    #[test]
    fn parallel_waves_groups_disjoint_reads_and_writes_and_separates_conflicts() {
        let empty = StagePlan::new();
        assert!(empty.is_empty());
        assert!(empty.parallel_waves().is_empty());

        // r1, r2 read X; w1 writes X; r3 reads X; w2 writes Y (disjoint from X).
        let plan = StagePlan::from_checked(&[
            SystemDescriptor::new("r1").reads("comp.x@1"),
            SystemDescriptor::new("r2").reads("comp.x@1"),
            SystemDescriptor::new("w1").writes("comp.x@1"),
            SystemDescriptor::new("r3").reads("comp.x@1"),
            SystemDescriptor::new("w2").writes("comp.y@1"),
        ]);
        let waves = plan.parallel_waves();
        assert_eq!(
            waves,
            vec![
                ParallelWave {
                    system_indices: vec![0, 1, 4],
                    systems: vec!["r1".into(), "r2".into(), "w2".into()],
                },
                ParallelWave {
                    system_indices: vec![2],
                    systems: vec!["w1".into()],
                },
                ParallelWave {
                    system_indices: vec![3],
                    systems: vec!["r3".into()],
                },
            ]
        );
    }

    #[test]
    fn parallel_waves_respects_trusted_barriers_explicit_edges_and_scope_writes() {
        let mut plan = StagePlan::new();
        plan.push_checked(SystemDescriptor::new("a").reads("comp.x@1"))
            .push_checked(SystemDescriptor::new("b").reads("comp.y@1").after("a"))
            .push_trusted(SystemDescriptor::new("legacy_barrier"))
            .push_checked(SystemDescriptor::new("scope_mut").writes(SCOPES))
            .push_checked(SystemDescriptor::new("cmd_user").reads(COMMANDS))
            .push_checked(SystemDescriptor::new("independent").reads("comp.z@1"));

        let waves = plan.parallel_waves();
        // Wave 0: [a] (b explicitly after a)
        // Wave 1: [b] (legacy_barrier blocks everything after it)
        // Wave 2: [legacy_barrier]
        // Wave 3: [scope_mut, independent] (cmd_user conflicts with $scopes write)
        // Wave 4: [cmd_user]
        assert_eq!(
            waves,
            vec![
                ParallelWave {
                    system_indices: vec![0],
                    systems: vec!["a".into()],
                },
                ParallelWave {
                    system_indices: vec![1],
                    systems: vec!["b".into()],
                },
                ParallelWave {
                    system_indices: vec![2],
                    systems: vec!["legacy_barrier".into()],
                },
                ParallelWave {
                    system_indices: vec![3, 5],
                    systems: vec!["scope_mut".into(), "independent".into()],
                },
                ParallelWave {
                    system_indices: vec![4],
                    systems: vec!["cmd_user".into()],
                },
            ]
        );
    }

    #[test]
    fn engine_builder_tick_stage_plan_orders_and_validates_systems() {
        let mut builder = EngineBuilder::new();
        builder
            .add_checked_system(
                SystemDescriptor::new("second")
                    .reads("engine.transform3d@1")
                    .after("first"),
                |_, _| Ok(()),
            )
            .unwrap();
        builder
            .add_checked_system(
                SystemDescriptor::new("first").writes("engine.transform3d@1"),
                |_, _| Ok(()),
            )
            .unwrap();
        builder
            .add_checked_system(
                SystemDescriptor::new("parallel_shape").writes("engine.shape@1"),
                |_, _| Ok(()),
            )
            .unwrap();
        let stage = builder.tick_stage_plan().unwrap();
        let waves = stage.parallel_waves();
        assert_eq!(waves.len(), 2);
        assert!(waves[0].systems.contains(&"first".to_string()));
        assert!(waves[0].systems.contains(&"parallel_shape".to_string()));
        assert_eq!(waves[1].systems, vec!["second".to_string()]);
    }

    #[test]
    fn parallel_wave_execution_matches_sequential_bit_exact_with_commands_events_and_checkpoints() {
        const SCENE_ID: &str = "d0000000-0000-4000-8000-000000000000";
        const OWNER_A: &str = "d0000000-0000-4000-8000-000000000001";
        const OWNER_B: &str = "d0000000-0000-4000-8000-000000000002";

        fn make_scene() -> Scene {
            let mut entities = BTreeMap::new();
            for (id, x) in [(OWNER_A, 1.0f32), (OWNER_B, 5.0f32)] {
                entities.insert(
                    id.into(),
                    EntityDef {
                        label: format!("Owner {id}"),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                engine_model::TRANSFORM.into(),
                                json!(Transform {
                                    translation: [x, 0.0, 0.0],
                                    ..Transform::default()
                                }),
                            ),
                            (
                                engine_model::SHAPE.into(),
                                json!({"kind": "box", "color": [0.2, 0.4, 0.6]}),
                            ),
                        ]),
                    },
                );
            }
            Scene {
                schema_version: 1,
                id: SCENE_ID.into(),
                label: "Parallel wave parity".into(),
                entities,
            }
        }

        fn build_engine(parallel_enabled: bool) -> Engine {
            let mut b = EngineBuilder::new();
            b.add_plugin(deferred_commands::DeferredCommandsPlugin)
                .unwrap();
            b.set_parallel_systems(parallel_enabled);
            // Wave 0: two parallel read-only observers emitting events + deferred spawn batches.
            b.add_parallel_system(
                SystemDescriptor::new("obs_a")
                    .reads(ENTITIES)
                    .reads(engine_model::TRANSFORM),
                |w, tick, buf| {
                    let t = w.get::<Transform>(OWNER_A)?.unwrap();
                    buf.emit("obs_a", OWNER_A, None, format!("x={}", t.translation[0]));
                    if tick.tick < 2 {
                        let owner = w.entity_lifetime(OWNER_A)?.unwrap();
                        let spawned_id = format!("d1000000-0000-4000-8000-{:012}", tick.tick + 1);
                        let mut batch = EntityBatch::default();
                        batch.spawn.insert(
                            spawned_id,
                            EntityDef {
                                label: format!("SpawnA {}", tick.tick),
                                parent: None,
                                components: BTreeMap::from([(
                                    engine_model::TRANSFORM.into(),
                                    json!(Transform::default()),
                                )]),
                            },
                        );
                        buf.defer_entity_batch(owner, batch);
                    }
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_system(
                SystemDescriptor::new("obs_b")
                    .reads(ENTITIES)
                    .reads(engine_model::TRANSFORM),
                |w, tick, buf| {
                    let t = w.get::<Transform>(OWNER_B)?.unwrap();
                    buf.emit("obs_b", OWNER_B, None, format!("x={}", t.translation[0]));
                    if tick.tick < 2 {
                        let owner = w.entity_lifetime(OWNER_B)?.unwrap();
                        let spawned_id = format!("d2000000-0000-4000-8000-{:012}", tick.tick + 1);
                        let mut batch = EntityBatch::default();
                        batch.spawn.insert(
                            spawned_id,
                            EntityDef {
                                label: format!("SpawnB {}", tick.tick),
                                parent: None,
                                components: BTreeMap::from([(
                                    engine_model::TRANSFORM.into(),
                                    json!(Transform::default()),
                                )]),
                            },
                        );
                        buf.defer_entity_batch(owner, batch);
                    }
                    Ok(())
                },
            )
            .unwrap();
            // Wave 1: checked writer moving all entities with Transform.
            b.add_checked_system(
                SystemDescriptor::new("move_all")
                    .writes(engine_model::TRANSFORM)
                    .after("obs_a")
                    .after("obs_b"),
                |w, _| {
                    for id in w.query::<Transform>()? {
                        w.get_mut::<Transform>(&id)?.unwrap().translation[0] += 1.25;
                    }
                    Ok(())
                },
            )
            .unwrap();
            // Wave 2: two post-move parallel observers.
            b.add_parallel_system(
                SystemDescriptor::new("post_a")
                    .reads(ENTITIES)
                    .reads(engine_model::TRANSFORM)
                    .after("move_all"),
                |w, _, buf| {
                    let count = w.ids()?.len();
                    let t = w.get::<Transform>(OWNER_A)?.unwrap();
                    buf.emit(
                        "post_a",
                        OWNER_A,
                        None,
                        format!("n={count},x={}", t.translation[0]),
                    );
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_system(
                SystemDescriptor::new("post_b")
                    .reads(ENTITIES)
                    .reads(engine_model::TRANSFORM)
                    .after("move_all"),
                |w, _, buf| {
                    let t = w.get::<Transform>(OWNER_B)?.unwrap();
                    buf.emit("post_b", OWNER_B, None, format!("x={}", t.translation[0]));
                    Ok(())
                },
            )
            .unwrap();
            b.build(make_scene(), 42).unwrap()
        }

        let mut par = build_engine(true);
        let mut seq = build_engine(false);

        // Host execution toggle must never alter catalog or catalog_hash.
        assert_eq!(par.catalog_hash(), seq.catalog_hash());
        assert_eq!(par.catalog(), seq.catalog());

        for _ in 0..6 {
            par.step(InputState::default()).unwrap();
            seq.step(InputState::default()).unwrap();

            assert_eq!(par.state_hash().unwrap(), seq.state_hash().unwrap());
            assert_eq!(par.checkpoint().unwrap(), seq.checkpoint().unwrap());
            assert_eq!(par.presentation_ref(), seq.presentation_ref());
            assert_eq!(par.world().events(), seq.world().events());

            let par_stats = par.parallel_wave_stats();
            let seq_stats = seq.parallel_wave_stats();
            assert_eq!(par_stats.waves_executed, 3);
            assert_eq!(seq_stats.waves_executed, 3);
            assert_eq!(seq_stats.parallel_waves_run, 0);
            assert_eq!(seq_stats.systems_run_in_parallel, 0);
            if parallel::worker_count() > 1 {
                assert_eq!(par_stats.parallel_waves_run, 2);
                assert_eq!(par_stats.systems_run_in_parallel, 4);
            }
        }
        // Deferred spawn batches from ticks 0 and 1 must have spawned 4 new entities.
        assert_eq!(par.world().ids().len(), 6);
    }

    #[test]
    fn parallel_wave_error_priority_and_access_enforcement_match_sequential() {
        const SCENE_ID: &str = "d3000000-0000-4000-8000-000000000000";
        const ENT: &str = "d3000000-0000-4000-8000-000000000001";
        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Parallel error parity".into(),
            entities: BTreeMap::from([(
                ENT.into(),
                EntityDef {
                    label: "Node".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        engine_model::TRANSFORM.into(),
                        json!(Transform::default()),
                    )]),
                },
            )]),
        };

        // Direct writes must be rejected when registering a parallel system.
        let mut bad_builder = EngineBuilder::new();
        assert!(
            bad_builder
                .add_parallel_system(
                    SystemDescriptor::new("bad").writes(engine_model::TRANSFORM),
                    |_, _, _| Ok(()),
                )
                .is_err()
        );

        let build_err_engine = |parallel_enabled: bool| -> Engine {
            let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
            b.add_parallel_system(
                SystemDescriptor::new("p0").reads(engine_model::TRANSFORM),
                |w, _, buf| {
                    assert!(w.get::<Transform>(ENT)?.is_some());
                    buf.emit("p0_ok", ENT, None, "before_error");
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_system(
                SystemDescriptor::new("p1_slow_fail").reads(engine_model::TRANSFORM),
                |_, _, buf| {
                    #[cfg(not(target_arch = "wasm32"))]
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    buf.emit("p1_should_drop", ENT, None, "dropped");
                    Err("p1 deliberate failure".into())
                },
            )
            .unwrap();
            b.add_parallel_system(
                SystemDescriptor::new("p2_fast_fail").reads(engine_model::TRANSFORM),
                |_, _, buf| {
                    buf.emit("p2_should_drop", ENT, None, "dropped");
                    Err("p2 deliberate failure".into())
                },
            )
            .unwrap();
            b.build(scene.clone(), 7).unwrap()
        };

        let mut par = build_err_engine(true);
        let mut seq = build_err_engine(false);
        let (par_res, par_trace) = par.step_traced(InputState::default());
        let (seq_res, seq_trace) = seq.step_traced(InputState::default());
        assert_eq!(par_res, Err("p1_slow_fail: p1 deliberate failure".into()));
        assert_eq!(par_res, seq_res);
        assert_eq!(par.world().events(), seq.world().events());
        assert_eq!(par.world().events().len(), 1);
        assert_eq!(par.world().events()[0].kind, "p0_ok");
        assert_eq!(par_trace.len(), seq_trace.len());
        assert_eq!(par_trace.len(), 2);
        assert_eq!(par_trace[0].system, "p0");
        assert_eq!(par_trace[1].system, "p1_slow_fail");

        // Undeclared read inside a ParallelSystemFn must latch an access violation.
        let mut undeclared = EngineBuilder::new();
        undeclared
            .add_parallel_system(SystemDescriptor::new("sneaky"), |w, _, _| {
                let _ignored = w.get::<Transform>(ENT);
                Ok(())
            })
            .unwrap();
        let mut e = undeclared.build(scene, 7).unwrap();
        assert!(
            e.step(InputState::default())
                .unwrap_err()
                .contains("undeclared read")
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn parallel_wave_actually_overlaps_workers_on_multicore_host() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        if parallel::worker_count() < 2 {
            return;
        }
        static ENTERED: AtomicUsize = AtomicUsize::new(0);
        ENTERED.store(0, Ordering::SeqCst);

        fn overlap_probe(
            _w: &ReadWorld<'_>,
            _tick: &TickContext,
            _buf: &mut ParallelCommandBuffer,
        ) -> Result<(), String> {
            ENTERED.fetch_add(1, Ordering::SeqCst);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while ENTERED.load(Ordering::SeqCst) < 2 {
                if std::time::Instant::now() >= deadline {
                    return Err("parallel wave workers did not overlap".into());
                }
                std::thread::yield_now();
            }
            Ok(())
        }

        let mut b = EngineBuilder::new().with_parallel_systems(true);
        b.add_parallel_system(
            SystemDescriptor::new("probe_a").reads(engine_model::TRANSFORM),
            overlap_probe,
        )
        .unwrap();
        b.add_parallel_system(
            SystemDescriptor::new("probe_b").reads(engine_model::TRANSFORM),
            overlap_probe,
        )
        .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "d4000000-0000-4000-8000-000000000000".into(),
            label: "Overlap probe".into(),
            entities: BTreeMap::new(),
        };
        let mut engine = b.build(scene, 1).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(ENTERED.load(Ordering::SeqCst), 2);
        let stats = engine.parallel_wave_stats();
        assert_eq!(stats.parallel_waves_run, 1);
        assert_eq!(stats.systems_run_in_parallel, 2);
    }

    #[test]
    fn disjoint_write_parallel_wave_matches_sequential_bit_exact_with_components_resources_and_dirty_tracking()
     {
        const SCENE_ID: &str = "e0000000-0000-4000-8000-000000000000";
        const ENT_1: &str = "e0000000-0000-4000-8000-000000000001";
        const ENT_2: &str = "e0000000-0000-4000-8000-000000000002";
        const COMP_X: &str = "test.comp_x@1";
        const COMP_Y: &str = "test.comp_y@1";
        const COMP_Z: &str = "test.comp_z@1";
        const RES_A: &str = "test.res_a@1";
        const RES_B: &str = "test.res_b@1";

        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompX {
            v: i32,
        }
        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompY {
            v: i32,
        }
        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompZ {
            sum: i32,
        }
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct ResA {
            total: i32,
        }
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct ResB {
            total: i32,
        }

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Disjoint write parallel parity".into(),
            entities: BTreeMap::from([
                (
                    ENT_1.into(),
                    EntityDef {
                        label: "Unit 1".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (COMP_X.into(), json!(CompX { v: 1 })),
                            (COMP_Y.into(), json!(CompY { v: 10 })),
                            (COMP_Z.into(), json!(CompZ { sum: 0 })),
                        ]),
                    },
                ),
                (
                    ENT_2.into(),
                    EntityDef {
                        label: "Unit 2".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (COMP_X.into(), json!(CompX { v: 3 })),
                            (COMP_Y.into(), json!(CompY { v: 20 })),
                            (COMP_Z.into(), json!(CompZ { sum: 0 })),
                        ]),
                    },
                ),
            ]),
        };

        let build = |parallel_enabled: bool| -> Engine {
            let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
            b.add_plugin(deferred_commands::DeferredCommandsPlugin)
                .unwrap();
            b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
                .unwrap();
            b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
                .unwrap();
            b.register_component::<CompZ>(COMP_Z, json!({}), |_| Ok(()))
                .unwrap();
            b.register_resource(RES_A, ResA::default(), |_| Ok(()))
                .unwrap();
            b.register_resource(RES_B, ResB::default(), |_| Ok(()))
                .unwrap();

            // Wave 0 (3 concurrent systems: CompX+ResA writer, CompY+ResB writer, CompZ reader+spawner).
            b.add_parallel_write_system(
                SystemDescriptor::new("a_write_x")
                    .writes(COMP_X)
                    .writes(RES_A),
                |w, tick, buf| {
                    let mut sum = w.resource::<ResA>()?.unwrap().total;
                    for (id, x) in w.iter::<CompX>()? {
                        let next = x.v + 2 + tick.tick as i32;
                        sum += next;
                        buf.set_component(id, CompX { v: next })?;
                    }
                    buf.set_resource(ResA { total: sum })?;
                    buf.emit("write_x", ENT_1, None, format!("sum={sum}"));
                    Ok(())
                },
            )
            .unwrap();

            b.add_parallel_write_system(
                SystemDescriptor::new("b_write_y")
                    .writes(COMP_Y)
                    .writes(RES_B),
                |w, tick, buf| {
                    let mut sum = w.resource::<ResB>()?.unwrap().total;
                    for (id, y) in w.iter::<CompY>()? {
                        if tick.tick == 2 && id == ENT_2 {
                            buf.remove_component::<CompY>(id)?;
                        } else {
                            let next = y.v + 5;
                            sum += next;
                            buf.set_component(id, CompY { v: next })?;
                        }
                    }
                    buf.set_resource(ResB { total: sum })?;
                    buf.emit("write_y", ENT_2, None, format!("sum={sum}"));
                    Ok(())
                },
            )
            .unwrap();

            b.add_parallel_system(
                SystemDescriptor::new("c_observe_z")
                    .reads(ENTITIES)
                    .reads(COMP_Z),
                |w, tick, buf| {
                    let count = w.query::<CompZ>()?.len();
                    buf.emit("obs_z", ENT_1, None, format!("count={count}"));
                    if tick.tick == 0 {
                        let owner = w.entity_lifetime(ENT_1)?.unwrap();
                        let mut batch = EntityBatch::default();
                        batch.spawn.insert(
                            "e0000000-0000-4000-8000-000000000099".into(),
                            EntityDef {
                                label: "Spawned".into(),
                                parent: None,
                                components: BTreeMap::from([(
                                    engine_model::TRANSFORM.into(),
                                    json!(Transform::default()),
                                )]),
                            },
                        );
                        buf.defer_entity_batch(owner, batch);
                    }
                    Ok(())
                },
            )
            .unwrap();

            // Wave 1 (automatically separated by RAW conflicts on CompX, CompY, ResA, ResB, CompZ).
            b.add_parallel_write_system(
                SystemDescriptor::new("d_combine_z")
                    .reads(COMP_X)
                    .reads(COMP_Y)
                    .reads(RES_A)
                    .reads(RES_B)
                    .writes(COMP_Z),
                |w, _, buf| {
                    let ra = w.resource::<ResA>()?.unwrap().total;
                    let rb = w.resource::<ResB>()?.unwrap().total;
                    for (id, x) in w.iter::<CompX>()? {
                        let y = w.get::<CompY>(id)?.map_or(0, |c| c.v);
                        buf.set_component(
                            id,
                            CompZ {
                                sum: x.v + y + ra + rb,
                            },
                        )?;
                    }
                    Ok(())
                },
            )
            .unwrap();

            b.build(scene.clone(), 99).unwrap()
        };

        let mut par = build(true);
        let mut seq = build(false);

        let summary = par.tick_stage_summary();
        assert_eq!(summary.total_systems, 4);
        assert_eq!(summary.total_waves, 2);
        assert_eq!(summary.parallel_waves, 1);
        assert_eq!(summary.max_wave_width, 3);
        assert_eq!(
            summary.waves[0].systems,
            vec!["a_write_x", "b_write_y", "c_observe_z"]
        );
        assert_eq!(summary.waves[1].systems, vec!["d_combine_z"]);
        assert_eq!(summary.conflicts.len(), 3);
        assert!(serde_json::to_value(&summary).unwrap()["total_waves"] == json!(2));

        assert_eq!(par.catalog_hash(), seq.catalog_hash());
        assert_eq!(par.catalog(), seq.catalog());

        for tick in 0..6 {
            if tick == 4 {
                let (pr, pt) = par.step_traced(InputState::default());
                let (sr, st) = seq.step_traced(InputState::default());
                pr.unwrap();
                sr.unwrap();
                assert_eq!(
                    serde_json::to_value(&pt).unwrap(),
                    serde_json::to_value(&st).unwrap()
                );
            } else {
                par.step(InputState::default()).unwrap();
                seq.step(InputState::default()).unwrap();
            }
            assert_eq!(par.state_hash().unwrap(), seq.state_hash().unwrap());
            assert_eq!(par.checkpoint().unwrap(), seq.checkpoint().unwrap());
            assert_eq!(par.presentation_ref(), seq.presentation_ref());
            assert_eq!(par.world().events(), seq.world().events());
            assert_eq!(par.last_step_delta(), seq.last_step_delta());

            if parallel::worker_count() > 1 {
                let stats = par.parallel_wave_stats();
                assert_eq!(stats.parallel_waves_run, 1);
                assert_eq!(stats.systems_run_in_parallel, 3);
            }
        }
        assert!(par.world().get::<CompY>(ENT_2).is_none());
        assert!(par.world().get::<CompZ>(ENT_1).unwrap().sum > 0);
        assert_eq!(par.world().ids().len(), 3);
    }

    #[test]
    fn disjoint_write_non_contiguous_waves_preserve_exact_event_and_error_order() {
        const SCENE_ID: &str = "e1000000-0000-4000-8000-000000000000";
        const ENT: &str = "e1000000-0000-4000-8000-000000000001";
        const COMP_X: &str = "test.nc_x@1";
        const COMP_Y: &str = "test.nc_y@1";
        const RES_A: &str = "test.nc_ra@1";
        const RES_B: &str = "test.nc_rb@1";

        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompX(i32);
        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompY(i32);
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct ResA(i32);
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct ResB(i32);

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Non-contiguous wave parity".into(),
            entities: BTreeMap::from([(
                ENT.into(),
                EntityDef {
                    label: "Node".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX(1))),
                        (COMP_Y.into(), json!(CompY(10))),
                    ]),
                },
            )]),
        };

        let build = |parallel_enabled: bool| -> Engine {
            let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
            b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
                .unwrap();
            b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
                .unwrap();
            b.register_resource(RES_A, ResA(0), |_| Ok(())).unwrap();
            b.register_resource(RES_B, ResB(0), |_| Ok(())).unwrap();

            // Ordered lexicographically: s0, s1, s2, s3.
            // Conflicts: s0->s1 (CompX), s2->s3 (CompY).
            // Parallel waves: Wave 0 = [s0 (0), s2 (2)], Wave 1 = [s1 (1), s3 (3)].
            b.add_parallel_write_system(
                SystemDescriptor::new("s0_write_x").writes(COMP_X),
                |w, _, buf| {
                    let v = w.get::<CompX>(ENT)?.unwrap().0 + 1;
                    buf.set_component(ENT, CompX(v))?;
                    buf.emit("e0", ENT, None, format!("x={v}"));
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("s1_read_x")
                    .reads(COMP_X)
                    .writes(RES_A),
                |w, _, buf| {
                    let v = w.get::<CompX>(ENT)?.unwrap().0 * 10;
                    buf.set_resource(ResA(v))?;
                    buf.emit("e1", ENT, None, format!("ra={v}"));
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("s2_write_y").writes(COMP_Y),
                |w, _, buf| {
                    let v = w.get::<CompY>(ENT)?.unwrap().0 + 3;
                    buf.set_component(ENT, CompY(v))?;
                    buf.emit("e2", ENT, None, format!("y={v}"));
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("s3_read_y")
                    .reads(COMP_Y)
                    .writes(RES_B),
                |w, _, buf| {
                    let v = w.get::<CompY>(ENT)?.unwrap().0 * 100;
                    buf.set_resource(ResB(v))?;
                    buf.emit("e3", ENT, None, format!("rb={v}"));
                    Ok(())
                },
            )
            .unwrap();
            b.build(scene.clone(), 13).unwrap()
        };

        let mut par = build(true);
        let mut seq = build(false);

        let summary = par.tick_stage_summary();
        assert_eq!(summary.total_waves, 2);
        assert_eq!(summary.parallel_waves, 2);
        assert_eq!(summary.waves[0].system_indices, vec![0, 2]);
        assert_eq!(summary.waves[1].system_indices, vec![1, 3]);

        for _ in 0..4 {
            par.step(InputState::default()).unwrap();
            seq.step(InputState::default()).unwrap();
            assert_eq!(par.state_hash().unwrap(), seq.state_hash().unwrap());
            assert_eq!(par.checkpoint().unwrap(), seq.checkpoint().unwrap());
            assert_eq!(par.world().events(), seq.world().events());
            let kinds: Vec<&str> = par
                .world()
                .events()
                .iter()
                .rev()
                .take(4)
                .map(|e| e.kind.as_str())
                .collect();
            assert_eq!(kinds, vec!["e3", "e2", "e1", "e0"]);
            if parallel::worker_count() > 1 {
                let stats = par.parallel_wave_stats();
                assert_eq!(stats.parallel_waves_run, 2);
                assert_eq!(stats.systems_run_in_parallel, 4);
            }
        }
    }

    #[test]
    fn parallel_write_access_enforcement_conflict_separation_and_error_priority() {
        const SCENE_ID: &str = "e2000000-0000-4000-8000-000000000000";
        const ENT: &str = "e2000000-0000-4000-8000-000000000001";
        const COMP_X: &str = "test.en_x@1";
        const COMP_Y: &str = "test.en_y@1";
        const RES_A: &str = "test.en_ra@1";

        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompX(i32);
        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompY(i32);
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct ResA(i32);

        // Capability writes are rejected at registration time.
        for cap in [ENTITIES, COMMANDS, SCOPES] {
            let mut b = EngineBuilder::new();
            assert!(
                b.add_parallel_write_system(
                    SystemDescriptor::new("bad_cap").writes(cap),
                    |_, _, _| Ok(()),
                )
                .is_err()
            );
        }

        // RAW, WAR, and WAW conflicts strictly separate parallel write systems into distinct waves.
        let mut conflict_builder = EngineBuilder::new();
        conflict_builder
            .register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        conflict_builder
            .add_parallel_write_system(
                SystemDescriptor::new("w0_reader").reads(COMP_X),
                |_, _, _| Ok(()),
            )
            .unwrap();
        conflict_builder
            .add_parallel_write_system(
                SystemDescriptor::new("w1_writer_a").writes(COMP_X),
                |_, _, _| Ok(()),
            )
            .unwrap();
        conflict_builder
            .add_parallel_write_system(
                SystemDescriptor::new("w2_writer_b").writes(COMP_X),
                |_, _, _| Ok(()),
            )
            .unwrap();
        conflict_builder
            .add_parallel_write_system(
                SystemDescriptor::new("w3_after_reader").reads(COMP_X),
                |_, _, _| Ok(()),
            )
            .unwrap();
        let summary = conflict_builder.tick_stage_plan().unwrap().summary();
        assert_eq!(summary.total_waves, 4);
        assert_eq!(summary.parallel_waves, 0);
        assert_eq!(summary.max_wave_width, 1);
        assert!(!summary.conflicts.is_empty());

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Enforcement & error priority".into(),
            entities: BTreeMap::from([(
                ENT.into(),
                EntityDef {
                    label: "Node".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX(1))),
                        (COMP_Y.into(), json!(CompY(2))),
                    ]),
                },
            )]),
        };

        // Undeclared component write, removal, and resource write must all latch violations
        // even when the callback ignores the returned Err.
        for case in 0..3 {
            let mut b = EngineBuilder::new();
            b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
                .unwrap();
            b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
                .unwrap();
            b.register_resource(RES_A, ResA(0), |_| Ok(())).unwrap();
            let run: ParallelWriteSystemFn = match case {
                0 => |_, _, buf| {
                    let _ignored = buf.set_component(ENT, CompY(99));
                    Ok(())
                },
                1 => |_, _, buf| {
                    let _ignored = buf.remove_component::<CompY>(ENT);
                    Ok(())
                },
                _ => |_, _, buf| {
                    let _ignored = buf.set_resource(ResA(99));
                    Ok(())
                },
            };
            b.add_parallel_write_system(SystemDescriptor::new("sneaky").writes(COMP_X), run)
                .unwrap();
            let mut engine = b.build(scene.clone(), 5).unwrap();
            let err = engine.step(InputState::default()).unwrap_err();
            assert!(err.contains("undeclared write"), "case {case}: {err}");
        }

        // First-error priority in a parallel write wave matches sequential bit-for-bit.
        let build_err = |parallel_enabled: bool| -> Engine {
            let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
            b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
                .unwrap();
            b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
                .unwrap();
            b.register_resource(RES_A, ResA(0), |_| Ok(())).unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("p0_ok").writes(COMP_X),
                |_, _, buf| {
                    buf.set_component(ENT, CompX(42))?;
                    buf.emit("p0_committed", ENT, None, "ok");
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("p1_slow_fail").writes(RES_A),
                |_, _, buf| {
                    #[cfg(not(target_arch = "wasm32"))]
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    buf.set_resource(ResA(77))?;
                    buf.emit("p1_dropped", ENT, None, "dropped");
                    Err("p1 failure".into())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("p2_fast_fail").writes(COMP_Y),
                |_, _, buf| {
                    buf.set_component(ENT, CompY(99))?;
                    buf.emit("p2_dropped", ENT, None, "dropped");
                    Err("p2 failure".into())
                },
            )
            .unwrap();
            b.build(scene.clone(), 5).unwrap()
        };

        let mut par = build_err(true);
        let mut seq = build_err(false);
        assert_eq!(
            par.step(InputState::default()),
            Err("p1_slow_fail: p1 failure".into())
        );
        assert_eq!(
            seq.step(InputState::default()),
            Err("p1_slow_fail: p1 failure".into())
        );
        assert_eq!(par.world().events(), seq.world().events());
        assert_eq!(par.world().events().len(), 1);
        assert_eq!(par.world().get::<CompX>(ENT), Some(&CompX(42)));
        assert_eq!(par.world().get::<CompY>(ENT), Some(&CompY(2)));
        assert_eq!(par.world().resource::<ResA>(), Some(&ResA(0)));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn disjoint_write_parallel_wave_actually_overlaps_workers_on_multicore_host() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        if parallel::worker_count() < 2 {
            return;
        }
        const SCENE_ID: &str = "e3000000-0000-4000-8000-000000000000";
        const ENT: &str = "e3000000-0000-4000-8000-000000000001";
        const COMP_X: &str = "test.ov_x@1";
        const COMP_Y: &str = "test.ov_y@1";

        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompX(i32);
        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompY(i32);

        static ENTERED_WRITERS: AtomicUsize = AtomicUsize::new(0);
        ENTERED_WRITERS.store(0, Ordering::SeqCst);

        fn wait_for_overlap() -> Result<(), String> {
            ENTERED_WRITERS.fetch_add(1, Ordering::SeqCst);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while ENTERED_WRITERS.load(Ordering::SeqCst) < 2 {
                if std::time::Instant::now() >= deadline {
                    return Err("disjoint write parallel workers did not overlap".into());
                }
                std::thread::yield_now();
            }
            Ok(())
        }

        let mut b = EngineBuilder::new().with_parallel_systems(true);
        b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
            .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("writer_x").writes(COMP_X),
            |_, _, buf| {
                wait_for_overlap()?;
                buf.set_component(ENT, CompX(111))
            },
        )
        .unwrap();
        b.add_parallel_write_system(
            SystemDescriptor::new("writer_y").writes(COMP_Y),
            |_, _, buf| {
                wait_for_overlap()?;
                buf.set_component(ENT, CompY(222))
            },
        )
        .unwrap();

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Overlap writers".into(),
            entities: BTreeMap::from([(
                ENT.into(),
                EntityDef {
                    label: "Node".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (COMP_X.into(), json!(CompX(0))),
                        (COMP_Y.into(), json!(CompY(0))),
                    ]),
                },
            )]),
        };
        let mut engine = b.build(scene, 1).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(ENTERED_WRITERS.load(Ordering::SeqCst), 2);
        assert_eq!(engine.world().get::<CompX>(ENT), Some(&CompX(111)));
        assert_eq!(engine.world().get::<CompY>(ENT), Some(&CompY(222)));
        let stats = engine.parallel_wave_stats();
        assert_eq!(stats.parallel_waves_run, 1);
        assert_eq!(stats.systems_run_in_parallel, 2);
    }

    #[test]
    fn wave45_pooled_parallel_wave_buffers_reuse_parity_and_bounded_caps() {
        const SCENE_ID: &str = "e4000000-0000-4000-8000-000000000000";
        const ENT_A: &str = "e4000000-0000-4000-8000-000000000001";
        const ENT_B: &str = "e4000000-0000-4000-8000-000000000002";
        const COMP_X: &str = "test.w45_x@1";
        const COMP_Y: &str = "test.w45_y@1";
        const RES_SCORE: &str = "test.w45_score@1";

        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompX(i32);
        #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct CompY(i32);
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        struct ResScore(i64);

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Wave 45 Pooled Buffers".into(),
            entities: BTreeMap::from([
                (
                    ENT_A.into(),
                    EntityDef {
                        label: "Alpha".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (COMP_X.into(), json!(CompX(1))),
                            (COMP_Y.into(), json!(CompY(10))),
                        ]),
                    },
                ),
                (
                    ENT_B.into(),
                    EntityDef {
                        label: "Beta".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (COMP_X.into(), json!(CompX(2))),
                            (COMP_Y.into(), json!(CompY(20))),
                        ]),
                    },
                ),
            ]),
        };

        let build = |parallel_enabled: bool| -> Engine {
            let mut b = EngineBuilder::new().with_parallel_systems(parallel_enabled);
            b.register_component::<CompX>(COMP_X, json!({}), |_| Ok(()))
                .unwrap();
            b.register_component::<CompY>(COMP_Y, json!({}), |_| Ok(()))
                .unwrap();
            b.register_resource(RES_SCORE, ResScore(0), |_| Ok(()))
                .unwrap();

            // 4-wide wave: 3 parallel writers (disjoint components/resource) + 1 parallel reader.
            b.add_parallel_write_system(
                SystemDescriptor::new("a_par_x")
                    .reads(COMP_X)
                    .writes(COMP_X),
                |world, tick, buf| {
                    let a = world.get::<CompX>(ENT_A)?.unwrap().0;
                    let b_val = world.get::<CompX>(ENT_B)?.unwrap().0;
                    buf.set_component(ENT_A, CompX(a + 3))?;
                    buf.set_component(ENT_B, CompX(b_val + 5))?;
                    buf.emit("tick_x", ENT_A, None, format!("t={}", tick.tick));
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("b_par_y")
                    .reads(COMP_Y)
                    .writes(COMP_Y),
                |world, tick, buf| {
                    let a = world.get::<CompY>(ENT_A)?.unwrap().0;
                    let b_val = world.get::<CompY>(ENT_B)?.unwrap().0;
                    buf.set_component(ENT_A, CompY(a + 7))?;
                    buf.set_component(ENT_B, CompY(b_val + 11))?;
                    buf.emit("tick_y", ENT_B, None, format!("t={}", tick.tick));
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_write_system(
                SystemDescriptor::new("c_par_score")
                    .reads(RES_SCORE)
                    .writes(RES_SCORE),
                |world, tick, buf| {
                    let cur = world.resource::<ResScore>()?.unwrap().0;
                    buf.set_resource(ResScore(cur + tick.tick as i64 + 1))?;
                    buf.emit("tick_score", ENT_A, Some(ENT_B.into()), "scored");
                    Ok(())
                },
            )
            .unwrap();
            b.add_parallel_system(
                SystemDescriptor::new("d_par_obs").reads(ENTITIES),
                |world, tick, buf| {
                    let count = world.ids()?.len();
                    buf.emit("obs", ENT_A, None, format!("t={}:n={count}", tick.tick));
                    Ok(())
                },
            )
            .unwrap();
            // Serial wave 1 reading all updated values.
            b.add_system(
                SystemDescriptor::new("e_serial_fold")
                    .reads(COMP_X)
                    .reads(COMP_Y)
                    .writes(RES_SCORE),
                |world, _| {
                    let total = i64::from(world.get::<CompX>(ENT_A).unwrap().0)
                        + i64::from(world.get::<CompY>(ENT_B).unwrap().0);
                    world.resource_mut::<ResScore>().unwrap().0 += total;
                    Ok(())
                },
            )
            .unwrap();

            b.build(scene.clone(), 45).unwrap()
        };

        let mut par = build(true);
        let mut seq = build(false);

        let mut mid_checkpoint = None;
        let mut caps_after_tick2 = None;

        for tick in 0..20 {
            if tick == 15 {
                let (pr, pt) = par.step_traced(InputState::default());
                let (sr, st) = seq.step_traced(InputState::default());
                pr.unwrap();
                sr.unwrap();
                assert_eq!(
                    json!(pt),
                    json!(st),
                    "traced step parity mismatch at tick {tick}"
                );
            } else {
                par.step(InputState::default()).unwrap();
                seq.step(InputState::default()).unwrap();
            }
            assert_eq!(
                par.state_hash().unwrap(),
                seq.state_hash().unwrap(),
                "state_hash mismatch at tick {tick}"
            );
            assert_eq!(par.world().events(), seq.world().events());

            if tick == 1 {
                caps_after_tick2 = Some(par.parallel_wave_scratch_caps());
            }
            if tick == 9 {
                mid_checkpoint = Some(par.checkpoint().unwrap());
            }
        }

        // Steady-state buffer reuse: capacities warmed by tick 2 stay stable through tick 20.
        let caps_early = caps_after_tick2.unwrap();
        let caps_late = par.parallel_wave_scratch_caps();
        assert_eq!(
            caps_early, caps_late,
            "parallel wave scratch grew in steady state"
        );
        assert!(caps_late.1 >= 5, "outputs pool should cover all 5 systems");
        // Systems 0..3 are parallel writers/readers and retain warm buffer capacities.
        assert!(caps_late.2[0].0 >= 2 && caps_late.2[0].2 >= 1);
        assert!(caps_late.2[1].0 >= 2 && caps_late.2[1].2 >= 1);
        assert!(caps_late.2[2].0 >= 1 && caps_late.2[2].2 >= 1);
        assert!(caps_late.2[3].2 >= 1);
        if parallel::worker_count() > 1 {
            assert!(
                caps_late.0 >= 4,
                "wave_slots should retain 4-wide wave capacity"
            );
            assert_eq!(par.parallel_wave_stats().parallel_waves_run, 1);
            assert_eq!(par.parallel_wave_stats().systems_run_in_parallel, 4);
        }

        // Mid-run checkpoint restore parity across remaining 10 ticks.
        let mut restored = build(true);
        restored.restore(mid_checkpoint.unwrap()).unwrap();
        for _ in 10..20 {
            restored.step(InputState::default()).unwrap();
        }
        assert_eq!(restored.state_hash().unwrap(), seq.state_hash().unwrap());
        assert_eq!(restored.checkpoint().unwrap(), seq.checkpoint().unwrap());

        // Bounded capacity cap enforcement after an oversized transient spike.
        let mut output = ParallelOutput::default();
        output.writes.reserve(MAX_PARALLEL_WRITES_CAP + 128);
        output
            .commands
            .commands
            .reserve(MAX_PARALLEL_COMMANDS_CAP + 128);
        output
            .commands
            .events
            .reserve(MAX_PARALLEL_EVENTS_CAP + 128);
        assert!(output.capacities().0 > MAX_PARALLEL_WRITES_CAP);
        assert!(output.capacities().1 > MAX_PARALLEL_COMMANDS_CAP);
        assert!(output.capacities().2 > MAX_PARALLEL_EVENTS_CAP);
        output.clear_and_cap();
        let capped = output.capacities();
        assert!(capped.0 <= MAX_PARALLEL_WRITES_CAP);
        assert!(capped.1 <= MAX_PARALLEL_COMMANDS_CAP);
        assert!(capped.2 <= MAX_PARALLEL_EVENTS_CAP);
    }
}
