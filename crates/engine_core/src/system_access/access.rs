//! Checked read-only (`ReadWorld`) and read-write (`SystemWorld`) views enforcing
//! declared component, resource, and kernel capability access boundaries at runtime.

use super::waves::{
    CAP_CHANGE_TRACKING, CAP_COMMANDS, CAP_ENTITIES, CAP_EVENTS, CAP_JOBS, CAP_RESERVATIONS,
    CAP_SCOPES, CAP_VALUES,
};
use super::{AccessIndex, COMMANDS, ENTITIES, EVENTS, JOBS, RESERVATIONS, SCOPES, VALUES};
use crate::*;
use std::cell::RefCell;

/// Access-checked immutable world view supplied to [`ParallelSystemFn`] callbacks.
///
/// Enforces declared `reads` via [`AccessIndex`] and latches access violations identically
/// to [`SystemWorld`], while sharing `&EngineWorld` safely across threads on `engine_model::parallel`.
pub struct ReadWorld<'a> {
    pub(super) world: &'a EngineWorld,
    pub(super) descriptor: &'a SystemDescriptor,
    pub(super) access: &'a AccessIndex,
    pub(super) violation: RefCell<Option<String>>,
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

    pub fn entity_handle(&self, id: &str) -> Result<Option<EntityHandle>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.entity_handle(id))
    }

    pub fn entity_id(&self, handle: EntityHandle) -> Result<Option<&str>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.entity_id(handle))
    }

    pub fn handles(&self) -> Result<&[EntityHandle], String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.handles())
    }

    pub fn get_by_handle<T: Component>(&self, handle: EntityHandle) -> Result<Option<&T>, String> {
        self.component::<T>()?;
        Ok(self.world.get_by_handle::<T>(handle))
    }

    pub fn iter_handles<T: Component>(
        &self,
    ) -> Result<impl Iterator<Item = (EntityHandle, &T)>, String> {
        self.component::<T>()?;
        Ok(self.world.iter_handles::<T>())
    }

    pub fn iter_pair_handles<A: Component, B: Component>(
        &self,
    ) -> Result<impl Iterator<Item = (EntityHandle, &A, &B)>, String> {
        self.component::<A>()?;
        self.component::<B>()?;
        Ok(self.world.iter_pair_handles::<A, B>())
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

    pub fn contains(&self, id: &str) -> Result<bool, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.contains(id))
    }

    pub fn is_resource_registered<T: 'static>(&self) -> bool {
        self.world
            .registry
            .resource_names_by_type
            .contains_key(&TypeId::of::<T>())
    }

    pub fn is_component_registered(&self, name: &str) -> bool {
        self.world.model_registry().contains(name)
    }

    pub fn has_component_named(&self, id: &str, name: &str) -> Result<bool, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        self.permit(name)?;
        Ok(self.world.has_component_named(id, name))
    }

    pub fn parent_by_handle(&self, handle: EntityHandle) -> Result<Option<&str>, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self.world.parent_by_handle(handle))
    }

    pub fn is_entity_active_by_handle(&self, handle: EntityHandle) -> Result<bool, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES)?;
        Ok(self
            .world
            .entity_view_by_handle(handle)
            .is_some_and(|v| v.is_active()))
    }

    pub fn domain_clock(&self, name: &str) -> Result<Option<&time::DomainClock>, String> {
        self.permit(time::TIME_DOMAINS)?;
        Ok(self.world.domain_clock(name))
    }

    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.world.extension::<T>()
    }

    pub fn scene_id(&self) -> &str {
        self.world.scene_id()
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

    #[inline]
    pub fn world_instance_id(&self) -> u64 {
        self.world.world_instance_id()
    }

    #[inline]
    pub fn world_swap_epoch(&self) -> u64 {
        self.world.world_swap_epoch()
    }

    #[inline]
    pub fn topology_epoch(&self) -> u64 {
        self.world.topology_epoch()
    }

    #[inline]
    pub fn persistent_epoch(&self) -> u64 {
        self.world.persistent_epoch()
    }

    #[inline]
    pub fn asset_ref_epoch(&self) -> u64 {
        self.world.asset_ref_epoch()
    }

    #[inline]
    pub fn ui_component_epoch(&self) -> u64 {
        self.world.ui_component_epoch()
    }

    #[inline]
    pub fn ecs_change_tick(&self) -> u32 {
        self.world.ecs_change_tick()
    }

    #[inline]
    pub fn resource_version_by_name(&self, name: &str) -> Option<u64> {
        self.world.resource_version_by_name(name)
    }

    pub fn component_last_changed_by_handle<T: Component>(
        &self,
        handle: EntityHandle,
    ) -> Result<Option<u32>, String> {
        self.component::<T>()?;
        Ok(self.world.component_last_changed_by_handle::<T>(handle))
    }

    /// Resolve JSON pointers on a resource bound by `engine.ui@1` without allocating a full
    /// resource JSON DOM. Requires declared read permission for `engine.ui@1`.
    pub fn read_ui_bound_resource_pointers(
        &self,
        resource_name: &str,
        pointers: &[&str],
    ) -> Result<Vec<Option<Value>>, String> {
        self.permit("engine.ui@1")?;
        self.world.read_resource_pointers(resource_name, pointers)
    }

    /// Execute a read-only extension query callback after verifying declared read access to
    /// `required_read` (for example, physics raycast occlusion extensions reading solver state).
    pub fn query_with_read<R>(
        &self,
        required_read: &str,
        f: impl FnOnce(&EngineWorld) -> Result<R, String>,
    ) -> Result<R, String> {
        self.permit(required_read)?;
        f(self.world)
    }

    /// Execute a read-only extension query callback after verifying declared read access to
    /// `optional_read` when that resource/component is registered in the world, or falling back
    /// to verifying `fallback_read` when `optional_read` is not installed (for example, custom
    /// particle collision adapters without a physics plugin).
    pub fn query_with_optional_read<R>(
        &self,
        optional_read: &str,
        fallback_read: &str,
        f: impl FnOnce(&EngineWorld) -> Result<R, String>,
    ) -> Result<R, String> {
        let installed = self.world.registry.resources.contains_key(optional_read)
            || self.world.registry.components.contains_key(optional_read);
        if installed {
            self.permit(optional_read)?;
        } else {
            self.permit(fallback_read)?;
        }
        f(self.world)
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
    pub(super) descriptor: &'a SystemDescriptor,
    pub(super) access: &'a AccessIndex,
    pub(super) violation: RefCell<Option<String>>,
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

    pub fn component_write_accessor<T: Component<Mutability = Mutable>>(
        &mut self,
    ) -> Result<ComponentWriteAccessor<'_, T>, String> {
        self.component::<T>(true)?;
        Ok(self.world.component_write_accessor::<T>())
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

    pub fn world_matrix(&self, id: &str) -> Result<glam::Mat4, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        self.component::<Transform>(false)?;
        self.world.world_matrix(id)
    }

    pub fn contains(&self, id: &str) -> Result<bool, String> {
        self.permit_cap(CAP_ENTITIES, ENTITIES, false)?;
        Ok(self.world.contains(id))
    }

    /// Show this tick's transforms at once instead of smoothing from the last tick,
    /// as after a teleport. Requires a declared write of `engine.transform3d@1`.
    pub fn mark_presentation_discontinuity(&mut self) -> Result<(), String> {
        self.component::<Transform>(true)?;
        self.world.mark_presentation_discontinuity();
        Ok(())
    }

    /// Recent events, oldest first, including earlier ticks. Filter by
    /// [`GameEvent::tick`] to react once.
    pub fn events(&self) -> Result<&[GameEvent], String> {
        self.permit_cap(CAP_EVENTS, EVENTS, false)?;
        Ok(self.world.events())
    }

    pub fn emit(
        &mut self,
        kind: &str,
        entity_id: &str,
        other_id: Option<&str>,
        message: &str,
    ) -> Result<(), String> {
        self.permit_cap(CAP_EVENTS, EVENTS, true)?;
        self.world.emit(kind, entity_id, other_id, message);
        Ok(())
    }
}
