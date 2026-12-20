//! Immutable, application-owned services such as typed animation adapters.
//! Services contain code, not mutable simulation state. Their descriptors enter
//! catalog identity; checkpoint restoration reuses the matching builder's code.
use crate::{EngineBuilder, EngineWorld, Registry, validate_wire_numbers};
use serde_json::Value;
use std::{
    any::{Any, TypeId},
    sync::Arc,
};

#[derive(Clone)]
pub(crate) struct ExtensionBinding {
    ty: TypeId,
    descriptor: Value,
    value: Arc<dyn Any + Send + Sync>,
}

impl EngineBuilder {
    /// Register one immutable service before registering consumers. Names and
    /// Rust types are unique. Callback behavior must be versioned in the
    /// descriptor or application identity, just like registered systems.
    pub fn register_extension<T: Send + Sync + 'static>(
        &mut self,
        name: &str,
        descriptor: Value,
        value: T,
    ) -> Result<&mut Self, String> {
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("Extension names require 1..128 non-control characters".into());
        }
        validate_wire_numbers(&descriptor)?;
        if serde_json::to_vec(&descriptor)
            .map_err(|error| error.to_string())?
            .len()
            > 65536
        {
            return Err("Extension descriptor exceeds 64 KiB".into());
        }
        if self.registry.extensions.contains_key(name)
            || self
                .registry
                .extensions
                .values()
                .any(|entry| entry.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate extension name or Rust type: {name}"));
        }
        self.registry.extensions.insert(
            name.to_owned(),
            ExtensionBinding {
                ty: TypeId::of::<T>(),
                descriptor,
                value: Arc::new(value),
            },
        );
        Ok(self)
    }

    /// Inspect registered service code without constructing a world or running startup.
    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
        get(&self.registry)
    }

    /// Update a typed, non-catalog internal hook shared across modular domain crates.
    /// Hooks must be pure deterministic code; they never enter catalog identity or saves.
    #[doc(hidden)]
    pub fn update_internal_hook<T: Clone + Default + Send + Sync + 'static>(
        &mut self,
        update: impl FnOnce(&mut T),
    ) {
        let mut current = self
            .registry
            .internal_hooks
            .get(&TypeId::of::<T>())
            .and_then(|v| v.downcast_ref::<T>())
            .cloned()
            .unwrap_or_default();
        update(&mut current);
        self.registry
            .internal_hooks
            .insert(TypeId::of::<T>(), Arc::new(current));
    }
}

impl EngineWorld {
    /// Immutable services are shared across worlds and are never checkpoint data.
    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
        get(&self.registry)
    }

    /// Read a typed, non-catalog internal hook installed during builder composition.
    #[doc(hidden)]
    pub fn internal_hook<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.registry
            .internal_hooks
            .get(&TypeId::of::<T>())
            .and_then(|v| v.downcast_ref::<T>())
    }
}

fn get<T: Send + Sync + 'static>(registry: &Registry) -> Option<&T> {
    registry
        .extensions
        .values()
        .find(|entry| entry.ty == TypeId::of::<T>())?
        .value
        .downcast_ref()
}

pub(crate) fn include_catalog(registry: &Registry, catalog: &mut Value) {
    // Preserve historical catalogs for applications that register no services.
    if !registry.extensions.is_empty() {
        catalog["extensions"] = registry
            .extensions
            .iter()
            .map(|(name, entry)| (name.clone(), entry.descriptor.clone()))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
}
