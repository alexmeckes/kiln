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

impl RegisteredSystem {
    pub(crate) fn invoke(&self, world: &mut EngineWorld, tick: &TickContext) -> Result<(), String> {
        match self.run {
            SystemRunner::Trusted(run) => run(world, tick),
            SystemRunner::Checked(run) => {
                let mut view = SystemWorld {
                    world,
                    descriptor: &self.descriptor,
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
    violation: RefCell<Option<String>>,
}

impl SystemWorld<'_> {
    pub(crate) fn denied<T>(&self, detail: String) -> Result<T, String> {
        let error = format!("System {} access violation: {detail}", self.descriptor.name);
        self.violation.borrow_mut().get_or_insert(error.clone());
        Err(error)
    }

    pub(crate) fn permit(&self, name: &str, write: bool) -> Result<(), String> {
        if self.descriptor.writes.iter().any(|n| n == name)
            || (!write && self.descriptor.reads.iter().any(|n| n == name))
        {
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
        self.permit(ENTITIES, false)?;
        Ok(self.world.ids())
    }

    pub fn parent(&self, id: &str) -> Result<Option<&str>, String> {
        self.permit(ENTITIES, false)?;
        Ok(self.world.parent(id))
    }

    pub fn entity_generation(&self, id: &str) -> Result<Option<u64>, String> {
        self.permit(ENTITIES, false)?;
        Ok(self.world.entity_generation(id))
    }

    pub fn entity_lifetime(
        &self,
        id: &str,
    ) -> Result<Option<deferred_commands::EntityLifetime>, String> {
        self.permit(ENTITIES, false)?;
        Ok(self.world.entity_lifetime(id))
    }

    /// Create a lifetime-bound scene scope; a parent must have the same owner.
    pub fn create_scope(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        parent: Option<&scopes::ScopeId>,
    ) -> Result<scopes::ScopeId, String> {
        self.permit(SCOPES, true)?;
        self.permit(ENTITIES, false)?;
        self.world.create_scope(owner, parent)
    }

    pub fn scope_observation(
        &self,
        scope: &scopes::ScopeId,
    ) -> Result<Option<scopes::ScopeObservation>, String> {
        self.permit(SCOPES, false)?;
        self.world.scope_observation(scope)
    }

    /// This broad capability may cancel deferred commands, computations,
    /// messages, timers and scalar contributions attached to the scope subtree. Their individual queue
    /// permissions are not required and no payload references are exposed.
    pub fn cancel_scope(&mut self, scope: &scopes::ScopeId) -> Result<bool, String> {
        self.permit(SCOPES, true)?;
        self.world.cancel_scope(scope)
    }

    pub fn release_scope(&mut self, scope: &scopes::ScopeId) -> Result<bool, String> {
        self.permit(SCOPES, true)?;
        self.world.release_scope(scope)
    }

    pub fn create_reservation_pool(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        capacity: u16,
    ) -> Result<reservations::ReservationPoolId, String> {
        self.permit(RESERVATIONS, true)?;
        self.permit(ENTITIES, false)?;
        self.world.create_reservation_pool(owner, capacity)
    }
    pub fn reservation_pool(
        &self,
        id: &reservations::ReservationPoolId,
    ) -> Result<Option<reservations::ReservationPoolObservation>, String> {
        self.permit(RESERVATIONS, false)?;
        self.world.reservation_pool(id)
    }
    pub fn remove_reservation_pool(
        &mut self,
        id: &reservations::ReservationPoolId,
    ) -> Result<bool, String> {
        self.permit(RESERVATIONS, true)?;
        self.world.remove_reservation_pool(id)
    }
    pub fn request_reservation(
        &mut self,
        pool: &reservations::ReservationPoolId,
        scope: &scopes::ScopeId,
        units: u16,
    ) -> Result<reservations::ReservationId, String> {
        self.permit(RESERVATIONS, true)?;
        self.permit(SCOPES, false)?;
        self.permit(ENTITIES, false)?;
        self.world.request_reservation(pool, scope, units)
    }
    pub fn reservation_observation(
        &self,
        id: &reservations::ReservationId,
    ) -> Result<Option<reservations::ReservationObservation>, String> {
        self.permit(RESERVATIONS, false)?;
        self.world.reservation_observation(id)
    }
    pub fn reservation_is_held(&self, id: &reservations::ReservationId) -> Result<bool, String> {
        self.permit(RESERVATIONS, false)?;
        self.permit(SCOPES, false)?;
        self.permit(ENTITIES, false)?;
        self.world.reservation_is_held(id)
    }
    pub fn release_reservation(
        &mut self,
        id: &reservations::ReservationId,
    ) -> Result<bool, String> {
        self.permit(RESERVATIONS, true)?;
        self.world.release_reservation(id)
    }
    pub fn take_reservation_receipt(
        &mut self,
        id: &reservations::ReservationId,
    ) -> Result<Option<reservations::ReservationObservation>, String> {
        self.permit(RESERVATIONS, true)?;
        self.world.take_reservation_receipt(id)
    }

    /// Create a scalar owned by an explicitly observed entity incarnation.
    pub fn create_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        base: f64,
    ) -> Result<value_modifiers::ScalarValueId<K>, String> {
        self.permit(VALUES, true)?;
        self.permit(ENTITIES, false)?;
        self.world.create_scalar_value::<K>(owner, base)
    }

    pub fn scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<Option<value_modifiers::ScalarValueObservation>, String> {
        self.permit(VALUES, false)?;
        self.world.scalar_value(id)
    }

    /// Read the cached resolved scalar without allocating inspection metadata.
    pub fn resolved_scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<Option<f64>, String> {
        self.permit(VALUES, false)?;
        self.world.resolved_scalar_value(id)
    }

    /// Updating an existing base does not borrow or replace its contribution set.
    pub fn set_scalar_base<K: Send + Sync + 'static>(
        &mut self,
        id: &value_modifiers::ScalarValueId<K>,
        base: f64,
    ) -> Result<(), String> {
        self.permit(VALUES, true)?;
        self.world.set_scalar_base(id, base)
    }

    pub fn remove_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        id: &value_modifiers::ScalarValueId<K>,
    ) -> Result<bool, String> {
        self.permit(VALUES, true)?;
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
        self.permit(VALUES, true)?;
        self.permit(SCOPES, false)?;
        self.permit(ENTITIES, false)?;
        self.world.add_scoped_value_modifier(id, scope, modifier)
    }

    pub fn remove_value_modifier(
        &mut self,
        id: &value_modifiers::ValueModifierId,
    ) -> Result<bool, String> {
        self.permit(VALUES, true)?;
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
        self.permit(COMMANDS, true)?;
        self.permit(ENTITIES, false)?;
        self.world.defer_entity_batch(owner, batch)
    }

    /// Enqueue structural work under an explicitly observed live scope.
    pub fn defer_scoped_entity_batch(
        &mut self,
        scope: &scopes::ScopeId,
        batch: EntityBatch,
    ) -> Result<deferred_commands::DeferredCommandId, String> {
        self.permit(COMMANDS, true)?;
        self.permit(ENTITIES, false)?;
        self.permit(SCOPES, false)?;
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
        self.permit(RESERVATIONS, false)?;
        self.permit(SCOPES, false)?;
        self.permit(ENTITIES, false)?;
        batch.guard_reservation(self.world, id)?;
        Ok(())
    }

    /// Observe one component or its absence on an exact live incarnation.
    pub fn observe_atomic_component<T: Component>(
        &self,
        target: &deferred_commands::EntityLifetime,
    ) -> Result<crate::atomic_commands::AtomicComponentObservation<T>, String> {
        self.component::<T>(false)?;
        self.permit(ENTITIES, false)?;
        self.world.observe_atomic_component::<T>(target)
    }

    /// Require a captured component value or absence without modifying it.
    pub fn guard_atomic_component<T: Component>(
        &self,
        batch: &mut crate::atomic_commands::AtomicCommandBatch,
        expected: &crate::atomic_commands::AtomicComponentObservation<T>,
    ) -> Result<(), String> {
        self.component::<T>(false)?;
        self.permit(ENTITIES, false)?;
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
        self.permit(COMMANDS, true)?;
        self.permit(ENTITIES, false)?;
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
        self.permit(COMMANDS, true)?;
        self.permit(ENTITIES, false)?;
        self.permit(SCOPES, false)?;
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
        self.permit(COMMANDS, false)?;
        Ok(self.world.pending_deferred_commands())
    }

    pub fn deferred_receipt(
        &self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<Option<&deferred_commands::DeferredReceipt>, String> {
        self.permit(COMMANDS, false)?;
        Ok(self.world.deferred_receipt(id))
    }

    pub fn deferred_receipts(
        &self,
    ) -> Result<impl Iterator<Item = &deferred_commands::DeferredReceipt>, String> {
        self.permit(COMMANDS, false)?;
        Ok(self.world.deferred_receipts())
    }

    pub fn take_deferred_receipt(
        &mut self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<Option<deferred_commands::DeferredReceipt>, String> {
        self.permit(COMMANDS, true)?;
        Ok(self.world.take_deferred_receipt(id))
    }

    pub fn cancel_deferred_command(
        &mut self,
        id: deferred_commands::DeferredCommandId,
    ) -> Result<bool, String> {
        self.permit(COMMANDS, true)?;
        Ok(self.world.cancel_deferred_command(id))
    }

    pub fn cancel_deferred_owned(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
    ) -> Result<usize, String> {
        self.permit(COMMANDS, true)?;
        Ok(self.world.cancel_deferred_owned(owner))
    }

    pub fn submit_job<J: jobs::RuntimeJob>(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobHandle<J>, String> {
        self.permit(JOBS, true)?;
        self.permit(ENTITIES, false)?;
        self.world.submit_job::<J>(owner, input, progress, options)
    }

    pub fn try_submit_job<J: jobs::RuntimeJob>(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobAdmission<J>, String> {
        self.permit(JOBS, true)?;
        self.permit(ENTITIES, false)?;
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
        self.permit(JOBS, true)?;
        self.permit(ENTITIES, false)?;
        self.permit(SCOPES, false)?;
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
        self.permit(JOBS, true)?;
        self.permit(ENTITIES, false)?;
        self.permit(SCOPES, false)?;
        self.world
            .try_submit_scoped_job::<J>(scope, input, progress, options)
    }

    pub fn job_input<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<J::Input>, String> {
        self.permit(JOBS, false)?;
        self.world.job_input(handle)
    }
    pub fn job_input_identity<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::JobInputIdentity>, String> {
        self.permit(JOBS, false)?;
        self.world.job_input_identity(handle)
    }

    pub fn replace_job<J: jobs::RuntimeJob>(
        &mut self,
        handle: &jobs::JobHandle<J>,
        input: J::Input,
        progress: J::Progress,
        options: jobs::JobOptions,
    ) -> Result<jobs::JobHandle<J>, String> {
        self.permit(JOBS, true)?;
        self.permit(ENTITIES, false)?;
        if self.world.job_has_scope(handle)? {
            self.permit(SCOPES, false)?;
        }
        self.world.replace_job(handle, input, progress, options)
    }

    pub fn job_observation<J: jobs::RuntimeJob>(
        &self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::TypedJobObservation<J>>, String> {
        self.permit(JOBS, false)?;
        self.world.job_observation(handle)
    }

    pub fn take_job_receipt<J: jobs::RuntimeJob>(
        &mut self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<Option<jobs::JobReceipt<J::Output>>, String> {
        self.permit(JOBS, true)?;
        self.world.take_job_receipt(handle)
    }

    pub fn cancel_job<J: jobs::RuntimeJob>(
        &mut self,
        handle: &jobs::JobHandle<J>,
    ) -> Result<bool, String> {
        self.permit(JOBS, true)?;
        self.world.cancel_job(handle)
    }

    pub fn cancel_jobs_owned(
        &mut self,
        owner: &deferred_commands::EntityLifetime,
    ) -> Result<usize, String> {
        self.permit(JOBS, true)?;
        Ok(self.world.cancel_jobs_owned(owner))
    }

    /// Named journal cursors are checkpoint state. These operations only move
    /// that consumer's cursor; typed queries never acknowledge it implicitly.
    pub fn subscribe_changes(&mut self, name: &str) -> Result<u64, String> {
        self.permit(change_tracking::CHANGE_TRACKING, true)?;
        self.world.subscribe_changes(name)
    }

    pub fn read_change_cursor(&self, name: &str) -> Result<change_tracking::ChangeBatch, String> {
        self.permit(change_tracking::CHANGE_TRACKING, false)?;
        self.world
            .read_change_cursor(name)
            .map_err(|e| e.to_string())
    }

    pub fn acknowledge_changes(&mut self, name: &str, through_revision: u64) -> Result<(), String> {
        self.permit(change_tracking::CHANGE_TRACKING, true)?;
        self.world
            .acknowledge_changes(name, through_revision)
            .map_err(|e| e.to_string())
    }

    pub fn resync_change_cursor(&mut self, name: &str) -> Result<u64, String> {
        self.permit(change_tracking::CHANGE_TRACKING, true)?;
        self.world
            .resync_change_cursor(name)
            .map_err(|e| e.to_string())
    }

    pub fn unsubscribe_changes(&mut self, name: &str) -> Result<bool, String> {
        self.permit(change_tracking::CHANGE_TRACKING, true)?;
        Ok(self.world.unsubscribe_changes(name))
    }

    pub fn world_transform(&self, id: &str) -> Result<Transform, String> {
        self.permit(ENTITIES, false)?;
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
    systems.push(RegisteredSystem {
        descriptor,
        run: SystemRunner::Checked(run),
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
            let mut targets = BTreeSet::new();
            if matches!(a.run, SystemRunner::Trusted(_))
                || matches!(b.run, SystemRunner::Trusted(_))
            {
                targets.insert("*".to_string());
            } else {
                for name in &a.descriptor.writes {
                    if b.descriptor.reads.contains(name) || b.descriptor.writes.contains(name) {
                        targets.insert(name.clone());
                    }
                }
                for name in &b.descriptor.writes {
                    if a.descriptor.reads.contains(name) {
                        targets.insert(name.clone());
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
