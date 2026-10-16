//! Typed decoding shared only within one validation of an immutable scene.
//!
//! This is not a runtime change cache. Every call to Scene::validate_with_registry
//! constructs a new context and still executes each registered validator. Cached
//! values are owned decodes; the source scene is only borrowed, never mutated.
use crate::Scene;
use serde::de::DeserializeOwned;
use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

type DecodeKey<'scene> = (&'scene str, &'scene str, TypeId);
type Decoded = Result<Rc<dyn Any>, String>;

/// An ephemeral view supplied to opt-in scene validators. `decode` reuses a
/// component's deserialization, not its semantic validation result. Successfully
/// decoded components remain readable even when their semantic validator failed.
///
/// Opt-in validators must treat decoded values as immutable, including through
/// interior mutability. Raw validators retain their independent decoding behavior.
pub struct ValidationContext<'scene> {
    scene: &'scene Scene,
    decoded: RefCell<BTreeMap<DecodeKey<'scene>, Decoded>>,
    component_names: BTreeSet<&'scene str>,
}

impl<'scene> ValidationContext<'scene> {
    pub(crate) fn new(scene: &'scene Scene) -> Self {
        Self {
            scene,
            decoded: RefCell::new(BTreeMap::new()),
            component_names: scene
                .entities
                .values()
                .flat_map(|entity| entity.components.keys().map(String::as_str))
                .collect(),
        }
    }

    pub fn scene(&self) -> &'scene Scene {
        self.scene
    }

    /// Decode the exact authored entity/component value as `T`. The type is part
    /// of the cache key, so another requested Rust type cannot reuse this decode.
    /// Missing entities/components return None; malformed values preserve serde's
    /// original error text. No decode survives into a later validation invocation.
    pub fn decode<T: DeserializeOwned + 'static>(
        &self,
        entity: &str,
        component: &str,
    ) -> Result<Option<Rc<T>>, String> {
        // The immutable source owns both this presence index and cache keys.
        // Absent component types need no per-entity lookup; validators still run.
        if !self.component_names.contains(component) {
            return Ok(None);
        }
        let Some((entity_id, definition)) = self.scene.entities.get_key_value(entity) else {
            return Ok(None);
        };
        let Some((component_name, value)) = definition.components.get_key_value(component) else {
            return Ok(None);
        };
        let key = (
            entity_id.as_str(),
            component_name.as_str(),
            TypeId::of::<T>(),
        );
        let cached = {
            let mut decoded = self.decoded.borrow_mut();
            decoded
                .entry(key)
                .or_insert_with(|| {
                    T::deserialize(value)
                        .map(|value| Rc::new(value) as Rc<dyn Any>)
                        .map_err(|error| error.to_string())
                })
                .clone()
        };
        cached.map(|value| {
            Some(
                value
                    .downcast::<T>()
                    .unwrap_or_else(|_| unreachable!("Decode cache keys include the exact TypeId")),
            )
        })
    }
}
