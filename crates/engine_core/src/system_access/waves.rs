//! System access indexing, deterministic parallel wave scheduling (`StagePlan`),
//! `EngineBuilder` system registration, validation, and catalog descriptors.

use super::{
    COMMANDS, CheckedSystemFn, ENTITIES, EVENTS, JOBS, ParallelOutput, ParallelSystemFn,
    ParallelWriteSystemFn, RESERVATIONS, ReadWorld, SCOPES, SystemActiveCheckFn, SystemRunner,
    SystemWorld, VALUES,
};
use crate::*;
use std::cell::RefCell;

pub(super) const CAP_ENTITIES: u8 = 1 << 0;
pub(super) const CAP_COMMANDS: u8 = 1 << 1;
pub(super) const CAP_JOBS: u8 = 1 << 2;
pub(super) const CAP_SCOPES: u8 = 1 << 3;
pub(super) const CAP_VALUES: u8 = 1 << 4;
pub(super) const CAP_RESERVATIONS: u8 = 1 << 5;
pub(super) const CAP_CHANGE_TRACKING: u8 = 1 << 6;
pub(super) const CAP_EVENTS: u8 = 1 << 7;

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
        EVENTS => CAP_EVENTS,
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
    pub(super) fn allows(&self, name: &str, write: bool) -> bool {
        self.writes.contains(name) || (!write && self.reads.contains(name))
    }

    #[inline]
    pub(super) fn allows_cap(&self, bit: u8, write: bool) -> bool {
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
    #[serde(default)]
    pub parallel_systems: usize,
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
                    SystemRunner::Parallel(_, _) | SystemRunner::ParallelWrite(_, _) => {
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
        // touching `$commands` or `$scopes` writes. Their buffered events conflict the
        // same way with Checked systems touching `$events`.
        let touches_replayed = |access: &AccessIndex| {
            access.allows_cap(CAP_COMMANDS | CAP_EVENTS, false)
                || access.allows_cap(CAP_SCOPES, true)
        };
        if (a.mode == SystemMode::Parallel
            && b.mode == SystemMode::Checked
            && touches_replayed(b_access))
            || (b.mode == SystemMode::Parallel
                && a.mode == SystemMode::Checked
                && touches_replayed(a_access))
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
        let parallel_systems = waves
            .iter()
            .filter(|wave| wave.system_indices.len() >= 2)
            .map(|wave| wave.system_indices.len())
            .sum();
        let max_wave_width = waves
            .iter()
            .map(|wave| wave.system_indices.len())
            .max()
            .unwrap_or(0);
        StagePlanSummary {
            total_systems: self.systems.len(),
            total_waves: waves.len(),
            parallel_waves,
            parallel_systems,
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
            SystemRunner::Parallel(_, _) | SystemRunner::ParallelWrite(_, _)
        )
    }

    #[inline]
    pub(crate) fn is_active(&self, world: &EngineWorld, tick: &TickContext) -> bool {
        match self.run {
            SystemRunner::Parallel(_, Some(check))
            | SystemRunner::ParallelWrite(_, Some(check)) => check(world, tick),
            _ => true,
        }
    }

    pub(crate) fn invoke_parallel_into(
        &self,
        world: &EngineWorld,
        tick: &TickContext,
        output: &mut ParallelOutput,
    ) -> Result<(), String> {
        output.clear_for_run();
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
            SystemRunner::Parallel(run, _) => {
                let result = run(&view, tick, &mut output.commands);
                match view.violation.into_inner() {
                    Some(error) => Err(error),
                    None => result,
                }
            }
            SystemRunner::ParallelWrite(run, _) => {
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
            SystemRunner::Parallel(_, _) | SystemRunner::ParallelWrite(_, _) => {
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
            SystemRunner::Parallel(_, _) | SystemRunner::ParallelWrite(_, _) => {
                let mut output = ParallelOutput::default();
                self.invoke_with_output(world, tick, &mut output)
            }
        }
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
        add_parallel(&mut self.systems, descriptor, None, run)?;
        Ok(self)
    }

    /// Register a read-only parallel tick system with a fast-path dormancy predicate.
    ///
    /// When `active_check(world, tick)` returns `false` on an untraced step, the system is
    /// skipped before worker-pool dispatch so waves with `<= 1` active system avoid pool wakes.
    pub fn add_parallel_system_when(
        &mut self,
        descriptor: SystemDescriptor,
        active_check: SystemActiveCheckFn,
        run: ParallelSystemFn,
    ) -> Result<&mut Self, String> {
        add_parallel(&mut self.systems, descriptor, Some(active_check), run)?;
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
        add_parallel_write(&mut self.systems, descriptor, None, run)?;
        Ok(self)
    }

    /// Register a disjoint-write parallel tick system with a fast-path dormancy predicate.
    ///
    /// When `active_check(world, tick)` returns `false` on an untraced step, the system is
    /// skipped before worker-pool dispatch so waves with `<= 1` active system avoid pool wakes.
    pub fn add_parallel_write_system_when(
        &mut self,
        descriptor: SystemDescriptor,
        active_check: SystemActiveCheckFn,
        run: ParallelWriteSystemFn,
    ) -> Result<&mut Self, String> {
        add_parallel_write(&mut self.systems, descriptor, Some(active_check), run)?;
        Ok(self)
    }

    /// Append a read access declaration to an already-registered tick system and refresh
    /// its precomputed access index (used by optional plugins extending built-in systems).
    pub fn add_system_read(
        &mut self,
        system_name: &str,
        read: impl Into<String>,
    ) -> Result<&mut Self, String> {
        let Some(system) = self
            .systems
            .iter_mut()
            .find(|s| s.descriptor.name == system_name)
        else {
            return Err(format!("Unknown system {system_name}"));
        };
        let read = read.into();
        if !system.descriptor.reads.contains(&read) {
            system.descriptor.reads.push(read);
            if system.access.is_some() {
                system.access = Some(Arc::new(AccessIndex::from_descriptor(&system.descriptor)));
            }
        }
        Ok(self)
    }

    /// Append a write access declaration to an already-registered tick system and refresh
    /// its precomputed access index (used by optional plugins extending built-in systems).
    pub fn add_system_write(
        &mut self,
        system_name: &str,
        write: impl Into<String>,
    ) -> Result<&mut Self, String> {
        let Some(system) = self
            .systems
            .iter_mut()
            .find(|s| s.descriptor.name == system_name)
        else {
            return Err(format!("Unknown system {system_name}"));
        };
        let write = write.into();
        if !system.descriptor.writes.contains(&write) {
            system.descriptor.writes.push(write);
            if system.access.is_some() {
                system.access = Some(Arc::new(AccessIndex::from_descriptor(&system.descriptor)));
            }
        }
        Ok(self)
    }

    /// Declare an optional read dependency for an already-registered tick system.
    /// If `read` is already registered as a component or resource, adds it immediately;
    /// otherwise promotes it automatically if a later plugin registers `read`.
    pub fn add_optional_system_read(
        &mut self,
        system_name: &str,
        read: impl Into<String>,
    ) -> Result<&mut Self, String> {
        self.add_optional_system_access(system_name, read.into(), false)
    }

    /// Declare an optional write dependency for an already-registered tick system.
    /// If `write` is already registered as a component or resource, adds it immediately;
    /// otherwise promotes it automatically if a later plugin registers `write`.
    pub fn add_optional_system_write(
        &mut self,
        system_name: &str,
        write: impl Into<String>,
    ) -> Result<&mut Self, String> {
        self.add_optional_system_access(system_name, write.into(), true)
    }

    fn add_optional_system_access(
        &mut self,
        system_name: &str,
        target: String,
        is_write: bool,
    ) -> Result<&mut Self, String> {
        if !self
            .systems
            .iter()
            .any(|s| s.descriptor.name == system_name)
        {
            return Err(format!("Unknown system {system_name}"));
        }
        if self.registry.components.contains_key(&target)
            || self.registry.resources.contains_key(&target)
        {
            if is_write {
                self.add_system_write(system_name, target)?;
            } else {
                self.add_system_read(system_name, target)?;
            }
        } else if !self
            .pending_optional_access
            .iter()
            .any(|(sys, name, w)| sys == system_name && name == &target && *w == is_write)
        {
            self.pending_optional_access
                .push((system_name.to_owned(), target, is_write));
        }
        Ok(self)
    }

    pub(crate) fn promote_optional_access(&mut self, registered_name: &str) {
        if self.pending_optional_access.is_empty() {
            return;
        }
        let mut matched = Vec::new();
        self.pending_optional_access
            .retain(|(sys, target, is_write)| {
                if target == registered_name {
                    matched.push((sys.clone(), *is_write));
                    false
                } else {
                    true
                }
            });
        for (sys, is_write) in matched {
            if is_write {
                let _ = self.add_system_write(&sys, registered_name);
            } else {
                let _ = self.add_system_read(&sys, registered_name);
            }
        }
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
    active_check: Option<SystemActiveCheckFn>,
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
        run: SystemRunner::Parallel(run, active_check),
        access,
    });
    Ok(())
}

fn add_parallel_write(
    systems: &mut Vec<RegisteredSystem>,
    descriptor: SystemDescriptor,
    active_check: Option<SystemActiveCheckFn>,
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
        run: SystemRunner::ParallelWrite(run, active_check),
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
        if matches!(system.run, SystemRunner::Parallel(_, _)) && !d.writes.is_empty() {
            return Err(format!(
                "Parallel system {} must not declare direct writes",
                d.name
            ));
        }
        if matches!(system.run, SystemRunner::ParallelWrite(_, _))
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
            if name == EVENTS {
                if !matches!(system.run, SystemRunner::Checked(_)) {
                    return Err(format!(
                        "Parallel system {} cannot declare {EVENTS}; its buffer emits without a declaration and it cannot read events",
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
        "systems": systems.iter().map(|s| json!({"name":s.descriptor.name,"mode":match s.run {SystemRunner::Trusted(_)=>"trusted",SystemRunner::Checked(_)=>"checked",SystemRunner::Parallel(_, _)|SystemRunner::ParallelWrite(_, _)=>"parallel"}})).collect::<Vec<_>>(),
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
        SystemRunner::Parallel(_, _) | SystemRunner::ParallelWrite(_, _) => {
            value["access_enforcement"] = json!("parallel");
        }
    }
    value
}
