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

#[derive(Clone, Copy)]
pub(crate) enum SystemRunner {
    Trusted(SystemFn),
    Checked(CheckedSystemFn),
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
}

impl RegisteredSystem {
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
        }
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

pub(crate) fn validate(registry: &Registry, systems: &[RegisteredSystem]) -> Result<(), String> {
    for system in systems {
        if !matches!(system.run, SystemRunner::Checked(_)) {
            continue;
        }
        let d = &system.descriptor;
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
        "systems": systems.iter().map(|s| json!({"name":s.descriptor.name,"mode":match s.run {SystemRunner::Trusted(_)=>"trusted",SystemRunner::Checked(_)=>"checked"}})).collect::<Vec<_>>(),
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
        .any(|s| matches!(s.run, SystemRunner::Checked(_)))
    {
        catalog["access_declarations"] = json!("per_system");
        catalog["system_access"] = plan(systems, startup, reconcile);
    }
}

pub(crate) fn descriptor(system: &RegisteredSystem) -> Value {
    let mut value =
        serde_json::to_value(&system.descriptor).expect("serializable system descriptor");
    if matches!(system.run, SystemRunner::Checked(_)) {
        value["access_enforcement"] = json!("checked");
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
}
