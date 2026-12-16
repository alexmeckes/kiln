//! Typed decoding shared only within one validation of an immutable scene.
//!
//! This is not a runtime change cache. Every call to Scene::validate_with_registry
//! constructs a new context and still executes each registered validator. Cached
//! values are owned decodes; the source scene is only borrowed, never mutated.
use crate::{ComponentRegistry, Scene};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

// Each component Value has a distinct, stable address while this immutable
// scene is borrowed. Use that address only for local cache lookup, never as
// authored identity, iteration order for callbacks, or serialized state.
// Including TypeId keeps alternate typed views of the same value independent.
type DecodeKey = (*const Value, TypeId);
type Decoded = Result<Rc<dyn Any>, String>;
type SharedDecode<'scene> = Option<(&'scene Value, Decoded)>;

/// Borrowed values withheld only in an internal live-validation projection.
/// Public scenes, snapshots and checkpoints always encode complete payloads.
#[doc(hidden)]
#[derive(Default)]
pub struct RuntimeValidationValues<'world> {
    sync_values: Vec<(&'world str, &'world str, &'world (dyn Any + Sync))>,
    values: Vec<(&'world str, &'world str, &'world dyn Any)>,
}

impl<'world> RuntimeValidationValues<'world> {
    #[doc(hidden)]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            sync_values: Vec::with_capacity(capacity),
            values: Vec::new(),
        }
    }

    #[doc(hidden)]
    pub fn is_empty(&self) -> bool {
        self.sync_values.is_empty() && self.values.is_empty()
    }

    #[doc(hidden)]
    pub fn insert_sync(
        &mut self,
        entity: &'world str,
        component: &'world str,
        value: &'world (dyn Any + Sync),
    ) {
        if !self.values.is_empty() {
            self.insert(entity, component, value);
            return;
        }
        if self
            .sync_values
            .last()
            .is_none_or(|&(e, c, _)| (e, c) < (entity, component))
        {
            self.sync_values.push((entity, component, value));
            return;
        }
        match self
            .sync_values
            .binary_search_by(|&(e, c, _)| (e, c).cmp(&(entity, component)))
        {
            Ok(idx) => self.sync_values[idx].2 = value,
            Err(idx) => self.sync_values.insert(idx, (entity, component, value)),
        }
    }

    #[doc(hidden)]
    pub fn insert(&mut self, entity: &'world str, component: &'world str, value: &'world dyn Any) {
        if !self.sync_values.is_empty() {
            self.values.reserve(self.sync_values.len() + 1);
            for (e, c, v) in self.sync_values.drain(..) {
                self.values.push((e, c, v));
            }
        }
        if self
            .values
            .last()
            .is_none_or(|&(e, c, _)| (e, c) < (entity, component))
        {
            self.values.push((entity, component, value));
            return;
        }
        match self
            .values
            .binary_search_by(|&(e, c, _)| (e, c).cmp(&(entity, component)))
        {
            Ok(idx) => self.values[idx].2 = value,
            Err(idx) => self.values.insert(idx, (entity, component, value)),
        }
    }

    pub(crate) fn as_sync_slice(
        &self,
    ) -> Option<&[(&'world str, &'world str, &'world (dyn Any + Sync))]> {
        self.values
            .is_empty()
            .then_some(self.sync_values.as_slice())
    }

    /// Exact withheld slots. A serialized JSON null alone is not evidence of omission.
    #[doc(hidden)]
    pub fn slots(&self) -> impl Iterator<Item = (&str, &str)> {
        let sync_iter = self.sync_values.iter().map(|&(e, c, _)| (e, c));
        let any_iter = self.values.iter().map(|&(e, c, _)| (e, c));
        sync_iter.chain(any_iter)
    }

    pub(crate) fn get_hinted(
        &self,
        hint: &Cell<usize>,
        entity: &str,
        component: &str,
    ) -> Option<&dyn Any> {
        if self.values.is_empty() {
            get_hinted_slice(&self.sync_values, hint, entity, component).map(|v| v as &dyn Any)
        } else {
            get_hinted_slice(&self.values, hint, entity, component)
        }
    }

    pub(crate) fn get_from(
        &self,
        cursor: &mut usize,
        entity: &str,
        component: &str,
    ) -> Option<&dyn Any> {
        if self.values.is_empty() {
            get_from_slice(&self.sync_values, cursor, entity, component).map(|v| v as &dyn Any)
        } else {
            get_from_slice(&self.values, cursor, entity, component)
        }
    }
}

pub(crate) fn get_from_sync_slice<'w>(
    slice: &[(&'w str, &'w str, &'w (dyn Any + Sync))],
    cursor: &mut usize,
    entity: &str,
    component: &str,
) -> Option<&'w (dyn Any + Sync)> {
    get_from_slice(slice, cursor, entity, component)
}

pub(crate) fn partition_point_sync_slice<'w>(
    slice: &[(&'w str, &'w str, &'w (dyn Any + Sync))],
    entity: &str,
) -> usize {
    slice.partition_point(|&(e, _, _)| e < entity)
}

fn get_hinted_slice<V: Copy>(
    values: &[(&str, &str, V)],
    hint: &Cell<usize>,
    entity: &str,
    component: &str,
) -> Option<V> {
    let len = values.len();
    if len == 0 {
        return None;
    }
    let mut idx = hint.get().min(len - 1);
    let target = (entity, component);
    // Fast path: same entity or sequential forward walk in sorted entity order.
    if values[idx].0 != entity {
        let limit = (idx + 8).min(len);
        let mut probe = idx + 1;
        while probe < limit && values[probe].0 < entity {
            probe += 1;
        }
        if probe < limit && values[probe].0 == entity {
            idx = probe;
            hint.set(idx);
        } else {
            return match values.binary_search_by(|&(e, c, _)| (e, c).cmp(&target)) {
                Ok(found) => {
                    hint.set(found);
                    Some(values[found].2)
                }
                Err(pos) => {
                    if pos < len {
                        hint.set(pos);
                    }
                    None
                }
            };
        }
    }
    // `values[idx].0 == entity`: walk the small contiguous slice for this entity.
    match values[idx].1.cmp(component) {
        std::cmp::Ordering::Equal => {
            hint.set(idx);
            Some(values[idx].2)
        }
        std::cmp::Ordering::Less => {
            let mut i = idx + 1;
            while i < len && values[i].0 == entity {
                match values[i].1.cmp(component) {
                    std::cmp::Ordering::Equal => {
                        hint.set(i);
                        return Some(values[i].2);
                    }
                    std::cmp::Ordering::Greater => {
                        hint.set(i);
                        return None;
                    }
                    std::cmp::Ordering::Less => i += 1,
                }
            }
            hint.set(i.min(len - 1));
            None
        }
        std::cmp::Ordering::Greater => {
            let mut i = idx;
            while i > 0 && values[i - 1].0 == entity {
                i -= 1;
                match values[i].1.cmp(component) {
                    std::cmp::Ordering::Equal => {
                        hint.set(i);
                        return Some(values[i].2);
                    }
                    std::cmp::Ordering::Less => {
                        hint.set(i);
                        return None;
                    }
                    std::cmp::Ordering::Greater => {}
                }
            }
            hint.set(i);
            None
        }
    }
}

fn get_from_slice<V: Copy>(
    values: &[(&str, &str, V)],
    cursor: &mut usize,
    entity: &str,
    component: &str,
) -> Option<V> {
    let target = (entity, component);
    while *cursor < values.len() {
        let entry = values[*cursor];
        match (entry.0, entry.1).cmp(&target) {
            std::cmp::Ordering::Less => *cursor += 1,
            std::cmp::Ordering::Equal => {
                *cursor += 1;
                return Some(entry.2);
            }
            std::cmp::Ordering::Greater => return None,
        }
    }
    None
}

/// An ephemeral view supplied to opt-in scene validators. `decode` reuses a
/// component's deserialization, not its semantic validation result. Successfully
/// decoded components remain readable even when their semantic validator failed.
///
/// Opt-in validators must treat decoded values as immutable, including through
/// interior mutability. Raw validators retain their independent decoding behavior.
pub struct ValidationContext<'scene> {
    scene: &'scene Scene,
    decoded: RefCell<HashMap<DecodeKey, Decoded>>,
    component_names: Vec<&'scene str>,
    shared: RefCell<HashMap<(&'scene str, TypeId), SharedDecode<'scene>>>,
    live: Option<&'scene RuntimeValidationValues<'scene>>,
    live_hint: Cell<usize>,
    checked_registry: Option<&'scene ComponentRegistry>,
}

impl<'scene> ValidationContext<'scene> {
    #[cfg(test)]
    pub(crate) fn new(scene: &'scene Scene, registry: &'scene ComponentRegistry) -> Self {
        let mut context = Self::new_without_names(scene, registry, None);
        let mut names: Vec<&'scene str> = Vec::new();
        for entity in scene.entities.values() {
            for kind in entity.components.keys() {
                if let Err(pos) = names.binary_search(&kind.as_str()) {
                    names.insert(pos, kind.as_str());
                }
            }
        }
        context.component_names = names;
        context
    }

    pub(crate) fn new_without_names(
        scene: &'scene Scene,
        registry: &'scene ComponentRegistry,
        live: Option<&'scene RuntimeValidationValues<'scene>>,
    ) -> Self {
        let shared = if registry.has_shared_decode {
            registry
                .components
                .iter()
                .filter(|(_, spec)| spec.share_identical_decode)
                .map(|(name, spec)| {
                    (
                        (
                            name.as_str(),
                            spec.typed
                                .as_ref()
                                .expect("Only typed components can opt in")
                                .type_id,
                        ),
                        None,
                    )
                })
                .collect()
        } else {
            HashMap::new()
        };
        Self {
            scene,
            decoded: RefCell::new(HashMap::new()),
            shared: RefCell::new(shared),
            component_names: Vec::new(),
            live,
            live_hint: Cell::new(0),
            checked_registry: None,
        }
    }

    pub(crate) fn finish_components(
        &mut self,
        names: Vec<&'scene str>,
        checked_registry: Option<&'scene ComponentRegistry>,
    ) {
        self.component_names = names;
        self.checked_registry = checked_registry;
    }

    /// Borrow a live value already checked by this exact registration in the
    /// current pass. A failed component pass can include skipped values (e.g.
    /// an overfull entity), so no caller can assume success in that case.
    /// This says nothing about bindings, hierarchy or other scene constraints.
    #[doc(hidden)]
    pub fn validated_runtime_component<T: Any>(
        &self,
        entity: &str,
        component: &str,
        registration: &crate::RuntimeComponentRegistration,
    ) -> Option<&T> {
        let registry = self.checked_registry?;
        if !registry.runtime_component_registration_matches(component, registration)
            || !self
                .scene
                .entities
                .get(entity)?
                .components
                .contains_key(component)
        {
            return None;
        }
        self.runtime_component(entity, component)
    }

    /// Membership in this immutable scene, including withheld, malformed and
    /// over-limit entries. Presence says nothing about successful validation.
    pub fn has_component(&self, component: &str) -> bool {
        self.component_names.binary_search(&component).is_ok()
    }

    pub fn scene(&self) -> &'scene Scene {
        self.scene
    }

    /// Borrow a withheld live component directly during internal runtime validation
    /// without JSON serialization or deserialization. Returns `None` during authored
    /// JSON scene validation or when the component was materialized in `scene()`.
    #[doc(hidden)]
    pub fn runtime_component<T: Any>(&self, entity: &str, component: &str) -> Option<&T> {
        self.live?
            .get_hinted(&self.live_hint, entity, component)?
            .downcast_ref::<T>()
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
        if !self.has_component(component) {
            return Ok(None);
        }
        let Some(definition) = self.scene.entities.get(entity) else {
            return Ok(None);
        };
        let Some((component_name, value)) = definition.components.get_key_value(component) else {
            return Ok(None);
        };
        self.decode_value(component_name, value).map(Some)
    }

    // The component validation loop already holds these source borrows. Reuse
    // them without resolving the entity/component again; both entry points must
    // use the same cache so scene validators observe the original typed decode.
    pub(crate) fn decode_value<T: DeserializeOwned + 'static>(
        &self,
        component_name: &'scene str,
        value: &'scene Value,
    ) -> Result<Rc<T>, String> {
        let key = (std::ptr::from_ref(value), TypeId::of::<T>());
        let cached = {
            let mut decoded = self.decoded.borrow_mut();
            decoded
                .entry(key)
                .or_insert_with(|| {
                    let mut shared = self.shared.borrow_mut();
                    let memo = shared.get_mut(&(component_name, TypeId::of::<T>()));
                    if let Some(Some((previous, decoded))) = memo.as_ref()
                        && exact_json_eq(previous, value)
                    {
                        return decoded.clone();
                    }
                    let result = T::deserialize(value)
                        .map(|value| Rc::new(value) as Rc<dyn Any>)
                        .map_err(|error| error.to_string());
                    if let Some(memo) = memo {
                        *memo = Some((value, result.clone()));
                    }
                    result
                })
                .clone()
        };
        cached.map(|value| {
            value
                .downcast::<T>()
                .unwrap_or_else(|_| unreachable!("Decode cache keys include the exact TypeId"))
        })
    }
}

// Value's numeric equality merges signed zeros. Decode reuse must preserve what
// a deserializer observes, including float bits and integer/float representation.
fn exact_json_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() || b.is_f64() => {
            a.is_f64() == b.is_f64() && a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| exact_json_eq(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ka, a), (kb, b))| ka == kb && exact_json_eq(a, b))
        }
        _ => left == right,
    }
}
