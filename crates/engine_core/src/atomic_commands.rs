//! Opt-in, captured entity/resource/message transactions at the deferred boundary.
//! Only scene validation and registered pure codecs/validators run during staging;
//! arbitrary whole-world invariants and subsystem reconciliation remain explicit.
use super::*;
use crate::deferred_commands::{DeferredCommandId, EntityLifetime};
use crate::messages::Message;
use crate::scopes::ScopeId;
use std::marker::PhantomData;
mod components;
mod reservation_guards;
pub use components::{
    AtomicComponentObservation, MAX_ATOMIC_COMPONENT_BYTES, MAX_ATOMIC_COMPONENT_WRITES,
    MAX_ATOMIC_COMPONENTS,
};
pub use reservation_guards::MAX_ATOMIC_RESERVATION_GUARDS;

pub const MAX_ATOMIC_RESOURCES: usize = 32;
pub const MAX_ATOMIC_RESOURCE_WRITES: usize = 32;
pub const MAX_ATOMIC_PUBLICATIONS: usize = 64;
pub const MAX_ATOMIC_RESOURCE_BYTES: usize = 64 * 1024;

type PreparedResource = Box<dyn Any + Send + Sync>;
type PrepareMessages = fn(&EngineWorld, &[Value]) -> Result<PreparedResource, String>;

// Match canonical_hash's JSON transport semantics without serialization or
// hashing allocations. Payload bounds are checked before these comparisons.
fn json_equivalent(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Number(left), Value::Number(right)) => match (left.as_f64(), right.as_f64()) {
            (Some(left), Some(right)) if left.is_finite() && right.is_finite() => {
                (left == 0. && right == 0.) || left.to_bits() == right.to_bits()
            }
            _ => false,
        },
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| json_equivalent(left, right))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, left)| {
                    right
                        .get(key)
                        .is_some_and(|right| json_equivalent(left, right))
                })
        }
        _ => false,
    }
}
fn optional_json_equivalent(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => json_equivalent(left, right),
        _ => false,
    }
}
fn entity_equivalent(left: &EntityDef, right: &EntityDef) -> bool {
    left.label == right.label
        && left.parent == right.parent
        && left.components.len() == right.components.len()
        && left.components.iter().all(|(name, left)| {
            right
                .components
                .get(name)
                .is_some_and(|right| json_equivalent(left, right))
        })
}

pub(crate) struct AtomicMessageAdapter {
    pub(crate) ty: TypeId,
    pub(crate) payload_ty: TypeId,
    pub(crate) normalize: fn(Value) -> Result<Value, String>,
    pub(crate) prepare: PrepareMessages,
}
impl Clone for AtomicMessageAdapter {
    fn clone(&self) -> Self {
        Self {
            ty: self.ty,
            payload_ty: self.payload_ty,
            normalize: self.normalize,
            prepare: self.prepare,
        }
    }
}
#[derive(Clone, Default)]
pub(crate) struct AtomicRegistry {
    resources: BTreeSet<String>,
    messages: BTreeMap<String, AtomicMessageAdapter>,
    components: BTreeSet<String>,
    // Derived only at explicit component opt-in; absent from catalog and saves.
    component_scratch: BTreeSet<String>,
    reservation_guards: bool,
}
pub(crate) fn installed(registry: &Registry) -> bool {
    registry.atomic_commands.is_some()
}

/// The resource's complete canonical value, captured without changing it.
/// This is exact-value CAS, not a revision or ABA guard.
#[derive(Serialize, Deserialize)]
#[serde(bound = "", deny_unknown_fields)]
pub struct AtomicResourceObservation<T> {
    scene_id: String,
    resource: String,
    value: Value,
    #[serde(skip)]
    marker: PhantomData<fn() -> T>,
}
impl<T> Clone for AtomicResourceObservation<T> {
    fn clone(&self) -> Self {
        Self {
            scene_id: self.scene_id.clone(),
            resource: self.resource.clone(),
            value: self.value.clone(),
            marker: PhantomData,
        }
    }
}
impl<T> std::fmt::Debug for AtomicResourceObservation<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AtomicResourceObservation")
            .field("scene_id", &self.scene_id)
            .field("resource", &self.resource)
            .field("value", &self.value)
            .finish()
    }
}
impl<T> AtomicResourceObservation<T> {
    pub fn resource_name(&self) -> &str {
        &self.resource
    }
    pub fn value(&self) -> &Value {
        &self.value
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceCas {
    resource: String,
    expected: Value,
    replacement: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceGuard {
    resource: String,
    expected: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Publication {
    channel: String,
    payload: Value,
}
/// Typed methods capture bounded wire operations; no effect closures enter a batch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtomicCommandBatch {
    pub entities: EntityBatch,
    resources: Vec<ResourceCas>,
    messages: Vec<Publication>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    components: Vec<components::ComponentWrite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resource_guards: Vec<ResourceGuard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    component_guards: Vec<components::ComponentGuard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reservation_guards: Vec<crate::reservations::ReservationId>,
}
impl AtomicCommandBatch {
    pub fn new(entities: EntityBatch) -> Self {
        Self {
            entities,
            ..Self::default()
        }
    }
    /// Names needed by checked admission, including every explicitly requested write.
    pub fn required_write_names(&self) -> impl Iterator<Item = &str> {
        self.resources
            .iter()
            .map(|r| r.resource.as_str())
            .chain(self.messages.iter().map(|m| m.channel.as_str()))
            .chain(components::write_names(&self.components))
    }
    /// Read permissions required by captured guards; these names grant no writes.
    pub fn required_read_names(&self) -> impl Iterator<Item = &str> {
        self.resource_guards
            .iter()
            .map(|guard| guard.resource.as_str())
            .chain(components::read_names(&self.component_guards))
            .chain(reservation_guards::read_names(&self.reservation_guards))
    }
    /// Require the observed resource prestate at admission and execution without
    /// writing it. A resource may appear only once across guards and writes.
    pub fn guard_resource<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicResourceObservation<T>,
    ) -> Result<&mut Self, String> {
        let name = resource_name::<T>(&world.registry)?;
        if expected.scene_id != world.scene_id || expected.resource != name {
            return Err(
                "Atomic resource observation belongs to another scene or registered type".into(),
            );
        }
        self.check_resource_key(name)?;
        canonical_resource(&world.registry, name, &expected.value)?;
        self.resource_guards.push(ResourceGuard {
            resource: name.into(),
            expected: expected.value.clone(),
        });
        Ok(self)
    }
    fn check_resource_key(&self, name: &str) -> Result<(), String> {
        if self.resources.len() + self.resource_guards.len() >= MAX_ATOMIC_RESOURCE_WRITES
            || self.resources.iter().any(|write| write.resource == name)
            || self
                .resource_guards
                .iter()
                .any(|guard| guard.resource == name)
        {
            return Err("Atomic resource operation capacity reached or resource repeated".into());
        }
        Ok(())
    }
    pub fn compare_exchange_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicResourceObservation<T>,
        replacement: T,
    ) -> Result<&mut Self, String> {
        let name = resource_name::<T>(&world.registry)?;
        if expected.scene_id != world.scene_id || expected.resource != name {
            return Err(
                "Atomic resource observation belongs to another scene or registered type".into(),
            );
        }
        self.check_resource_key(name)?;
        canonical_resource(&world.registry, name, &expected.value)?;
        let replacement = serde_json::to_value(replacement).map_err(|e| e.to_string())?;
        let (_, replacement) = decode_resource(&world.registry, name, &replacement)?;
        self.resources.push(ResourceCas {
            resource: name.into(),
            expected: expected.value.clone(),
            replacement,
        });
        Ok(self)
    }
    pub fn publish_message<T: Message>(
        &mut self,
        world: &EngineWorld,
        value: T,
    ) -> Result<&mut Self, String> {
        let registry = registry(&world.registry)?;
        let adapter = registry
            .messages
            .get(T::NAME)
            .ok_or("Message channel has not opted into atomic commands")?;
        if adapter.payload_ty != TypeId::of::<T>() {
            return Err("Atomic message payload Rust type differs from registration".into());
        }
        if self.messages.len() >= MAX_ATOMIC_PUBLICATIONS {
            return Err("Atomic publication capacity reached".into());
        }
        let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
        let payload = (adapter.normalize)(value)?;
        self.messages.push(Publication {
            channel: T::NAME.into(),
            payload,
        });
        Ok(self)
    }
    fn into_parts(self) -> (EntityBatch, AtomicPayload) {
        (
            self.entities,
            AtomicPayload {
                sources: BTreeMap::new(),
                resources: self.resources,
                messages: self.messages,
                components: self.components,
                resource_guards: self.resource_guards,
                component_guards: self.component_guards,
                reservation_guards: self.reservation_guards,
            },
        )
    }
}

/// Sharing the existing queue avoids a second boundary or receipt namespace.
pub struct AtomicCommandsPlugin;
impl Plugin for AtomicCommandsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder
            .registry
            .resources
            .get(crate::deferred_commands::DEFERRED_COMMANDS)
            .is_some_and(|b| b.ty == TypeId::of::<crate::deferred_commands::DeferredCommands>())
        {
            return Err("Install DeferredCommandsPlugin before AtomicCommandsPlugin".into());
        }
        if installed(&builder.registry) {
            return Err("AtomicCommandsPlugin is already installed".into());
        }
        builder.registry.atomic_commands = Some(AtomicRegistry::default());
        refresh_descriptor(builder);
        Ok(())
    }
}
fn registry(registry: &Registry) -> Result<&AtomicRegistry, String> {
    registry
        .atomic_commands
        .as_ref()
        .ok_or("Install AtomicCommandsPlugin first".into())
}
fn resource_name<T: 'static>(reg: &Registry) -> Result<&str, String> {
    let atomic = registry(reg)?;
    let name = reg
        .resource_names_by_type
        .get(&TypeId::of::<T>())
        .ok_or("Unregistered atomic resource Rust type")?;
    if !atomic.resources.contains(name) {
        return Err("Resource has not opted into atomic commands".into());
    }
    Ok(name)
}
impl EngineBuilder {
    /// Opt in an existing custom resource. Engine authority and message channel
    /// resources cannot be overwritten through CAS.
    pub fn enable_atomic_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &mut self,
    ) -> Result<&mut Self, String> {
        let atomic = registry(&self.registry)?;
        let name = self
            .registry
            .resource_names_by_type
            .get(&TypeId::of::<T>())
            .ok_or("Register the resource before atomic opt-in")?
            .clone();
        let binding = &self.registry.resources[&name];
        if name.starts_with("engine.")
            || binding.descriptor.get("message_contract").is_some()
            || name.is_empty()
            || name.len() > 128
        {
            return Err("Built-in authority, message channels or invalid resource names cannot use atomic CAS".into());
        }
        if atomic.resources.len() >= MAX_ATOMIC_RESOURCES || atomic.resources.contains(&name) {
            return Err(
                "Atomic resource registration capacity reached or resource repeated".into(),
            );
        }
        self.registry
            .atomic_commands
            .as_mut()
            .unwrap()
            .resources
            .insert(name);
        refresh_descriptor(self);
        Ok(self)
    }
    pub fn enable_atomic_message<T: Message>(&mut self) -> Result<&mut Self, String> {
        let atomic = registry(&self.registry)?;
        let adapter = crate::messages::atomic_adapter::<T>();
        if !self.registry.resources.get(T::NAME).is_some_and(|binding| {
            binding.ty == adapter.ty && binding.descriptor.get("message_contract").is_some()
        }) {
            return Err("Register the exact typed message channel before atomic opt-in".into());
        }
        if atomic.messages.len() >= crate::messages::MAX_CHANNELS
            || atomic.messages.contains_key(T::NAME)
        {
            return Err("Atomic message registration capacity reached or channel repeated".into());
        }
        self.registry
            .atomic_commands
            .as_mut()
            .unwrap()
            .messages
            .insert(T::NAME.into(), adapter);
        refresh_descriptor(self);
        Ok(self)
    }
}
impl EngineWorld {
    pub fn observe_atomic_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &self,
    ) -> Result<AtomicResourceObservation<T>, String> {
        let name = resource_name::<T>(&self.registry)?;
        let wire = self.resource_json(name)?;
        let (_, value) = decode_resource(&self.registry, name, &wire)?;
        Ok(AtomicResourceObservation {
            scene_id: self.scene_id.clone(),
            resource: name.into(),
            value,
            marker: PhantomData,
        })
    }
    pub fn defer_atomic_batch(
        &mut self,
        owner: &EntityLifetime,
        batch: AtomicCommandBatch,
    ) -> Result<DeferredCommandId, String> {
        registry(&self.registry)?;
        let (entities, payload) = batch.into_parts();
        self.defer_entity_batch_with_atomic(owner, entities, None, Some(payload))
    }
    pub fn defer_scoped_atomic_batch(
        &mut self,
        scope: &ScopeId,
        batch: AtomicCommandBatch,
    ) -> Result<DeferredCommandId, String> {
        registry(&self.registry)?;
        let owner = crate::scopes::require_live_scope(self, scope)?;
        let (entities, payload) = batch.into_parts();
        self.defer_entity_batch_with_atomic(&owner, entities, Some(scope), Some(payload))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AtomicPayload {
    /// Exact canonical definitions for every replaced or removed incarnation.
    sources: BTreeMap<String, EntityDef>,
    resources: Vec<ResourceCas>,
    messages: Vec<Publication>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    components: Vec<components::ComponentWrite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resource_guards: Vec<ResourceGuard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    component_guards: Vec<components::ComponentGuard>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reservation_guards: Vec<crate::reservations::ReservationId>,
}
pub(crate) struct CausalComponentWrites {
    pub(crate) inserted: Vec<(String, String)>,
    pub(crate) removed: Vec<(String, String)>,
}

impl AtomicPayload {
    pub(crate) fn causal_component_writes(&self) -> CausalComponentWrites {
        let mut inserted = Vec::new();
        let mut removed = Vec::new();
        for write in &self.components {
            let pair = (
                write.target_entity().to_owned(),
                write.component_name().to_owned(),
            );
            if write.is_removal() {
                removed.push(pair);
            } else {
                inserted.push(pair);
            }
        }
        CausalComponentWrites { inserted, removed }
    }
}
fn source_ids(batch: &EntityBatch, removed: &BTreeSet<String>) -> BTreeSet<String> {
    batch
        .replace
        .keys()
        .chain(removed.iter())
        .cloned()
        .collect()
}
pub(crate) fn entities_empty(batch: &EntityBatch) -> bool {
    batch.spawn.is_empty() && batch.replace.is_empty() && batch.despawn.is_empty()
}
pub(crate) fn prepare_entities(
    world: &EngineWorld,
    batch: &EntityBatch,
    payload: &AtomicPayload,
) -> Result<Option<entity_lifecycle::PreparedEntityBatch>, String> {
    check_read_guards(world, payload)?;
    if payload.components.is_empty() {
        return if entities_empty(batch) {
            Ok(None)
        } else {
            world.prepare_entity_batch(batch.clone()).map(Some)
        };
    }
    let removed = world.subtree_ids(&batch.despawn);
    components::validate_shape(&payload.components, batch, &removed)?;
    let effective = components::materialize(world, batch, &payload.components)?;
    world.prepare_entity_batch(effective).map(Some)
}
pub(crate) fn component_endpoints(
    world: &EngineWorld,
    payload: &AtomicPayload,
    batch: &EntityBatch,
) -> Result<BTreeSet<String>, String> {
    let mut endpoints = components::endpoints(world, &payload.components)?;
    endpoints.extend(components::read_endpoints(&payload.component_guards));
    endpoints.retain(|id| !batch.spawn.contains_key(id));
    Ok(endpoints)
}
pub(crate) fn validate_component_guards(
    payload: &AtomicPayload,
    guards: &BTreeMap<String, u64>,
) -> Result<(), String> {
    components::validate_guards(&payload.components, guards)
        .and_then(|()| components::validate_read_guards(&payload.component_guards, guards))
}
fn value_bytes(value: &Value) -> Result<(), String> {
    validate_wire_numbers(value)?;
    if crate::canonical_hash::json_byte_len(value)? > MAX_ATOMIC_RESOURCE_BYTES {
        return Err("Atomic resource value exceeds 64 KiB".into());
    }
    Ok(())
}
fn decode_resource(
    reg: &Registry,
    name: &str,
    value: &Value,
) -> Result<(PreparedResource, Value), String> {
    if !registry(reg)?.resources.contains(name) {
        return Err("Resource has not opted into atomic commands".into());
    }
    value_bytes(value)?;
    let binding = &reg.resources[name];
    let decoded = (binding.decode)(value)?;
    (binding.validate)(decoded.as_ref())?;
    let canonical = (binding.encode)(decoded.as_ref())?;
    value_bytes(&canonical)?;
    Ok((decoded, canonical))
}
fn canonical_resource(
    reg: &Registry,
    name: &str,
    value: &Value,
) -> Result<PreparedResource, String> {
    let (decoded, canonical) = decode_resource(reg, name, value)?;
    if !json_equivalent(&canonical, value) {
        return Err("Atomic resource payload is not codec-canonical".into());
    }
    Ok(decoded)
}
pub(crate) fn validate_shape(
    payload: &AtomicPayload,
    batch: &EntityBatch,
    removed: &BTreeSet<String>,
) -> Result<(), String> {
    components::validate_shape(&payload.components, batch, removed)?;
    components::validate_read_shape(&payload.component_guards, &payload.components)?;
    reservation_guards::validate_shape(&payload.reservation_guards)?;
    let expected_sources = batch.replace.len()
        + removed
            .iter()
            .filter(|id| !batch.replace.contains_key(*id))
            .count();
    let sources_match = payload.sources.len() == expected_sources
        && batch
            .replace
            .keys()
            .all(|id| payload.sources.contains_key(id))
        && removed.iter().all(|id| payload.sources.contains_key(id));
    if !sources_match
        || payload.resources.len() + payload.resource_guards.len() > MAX_ATOMIC_RESOURCE_WRITES
        || payload.messages.len() > MAX_ATOMIC_PUBLICATIONS
    {
        return Err("Invalid atomic source coverage or operation capacity".into());
    }
    let mut names = BTreeSet::new();
    for guard in &payload.resource_guards {
        if guard.resource.is_empty() || guard.resource.len() > 128 || !names.insert(&guard.resource)
        {
            return Err("Atomic read resource names are invalid or repeated".into());
        }
        value_bytes(&guard.expected)?;
    }
    for write in &payload.resources {
        if write.resource.is_empty() || write.resource.len() > 128 || !names.insert(&write.resource)
        {
            return Err("Atomic CAS resource names are invalid or repeated".into());
        }
        value_bytes(&write.expected)?;
        value_bytes(&write.replacement)?;
    }
    for message in &payload.messages {
        if message.channel.is_empty() || message.channel.len() > 96 {
            return Err("Invalid atomic message channel name".into());
        }
        validate_wire_numbers(&message.payload)?;
        if crate::canonical_hash::json_byte_len(&message.payload)?
            > crate::messages::MAX_PAYLOAD_BYTES
        {
            return Err("Atomic message payload exceeds 4 KiB".into());
        }
    }
    Ok(())
}
pub(crate) fn validate_payload(
    world: &EngineWorld,
    payload: &AtomicPayload,
    batch: &EntityBatch,
    removed: &BTreeSet<String>,
) -> Result<(), String> {
    let reg = registry(&world.registry)?;
    validate_shape(payload, batch, removed)?;
    components::validate_payload(world, &payload.components)?;
    components::validate_read_payload(world, &payload.component_guards)?;
    reservation_guards::validate_saved(world, &payload.reservation_guards)?;
    for guard in &payload.resource_guards {
        canonical_resource(&world.registry, &guard.resource, &guard.expected)?;
    }
    if !payload.sources.is_empty() {
        let mut ecs = EcsWorld::new();
        for (id, entity) in &payload.sources {
            if entity.parent.as_ref() == Some(id) {
                return Err("Atomic source entity cannot parent itself".into());
            }
            validate_source_entity(world, entity, &mut ecs)?;
        }
    }
    for write in &payload.resources {
        canonical_resource(&world.registry, &write.resource, &write.expected)?;
        canonical_resource(&world.registry, &write.resource, &write.replacement)?;
    }
    for message in &payload.messages {
        let adapter = reg
            .messages
            .get(&message.channel)
            .ok_or("Atomic message channel has not opted in")?;
        if !json_equivalent(
            &(adapter.normalize)(message.payload.clone())?,
            &message.payload,
        ) {
            return Err("Atomic message payload is not codec-canonical".into());
        }
    }
    Ok(())
}
fn validate_source_entity(
    world: &EngineWorld,
    entity: &EntityDef,
    ecs: &mut EcsWorld,
) -> Result<(), String> {
    if entity.label.trim().is_empty()
        || entity.label.chars().count() > engine_model::MAX_LABEL_CHARS
        || entity.label.chars().any(char::is_control)
        || entity.components.len() > engine_model::MAX_COMPONENTS_PER_ENTITY
        || entity
            .parent
            .as_deref()
            .is_some_and(|id| !engine_model::is_canonical_uuid(id))
    {
        return Err("Invalid atomic source entity label, parent or component capacity".into());
    }
    // Source preimages are canonical runtime observations. Decode in a detached
    // ECS to reject malformed/noncanonical saved data without checking current
    // entity liveness or running scene/restore/reconciliation callbacks.
    let id = ecs.spawn_empty().id();
    for (name, value) in &entity.components {
        if !world
            .registry
            .model
            .validate_component(name, value)
            .is_empty()
        {
            return Err(format!("Invalid atomic source component {name}"));
        }
        validate_wire_numbers(value)?;
        let binding = world
            .registry
            .components
            .get(name)
            .ok_or("Missing atomic source runtime codec")?;
        (binding.insert)(ecs, id, value.clone())?;
        if !optional_json_equivalent((binding.encode)(ecs, id)?.as_ref(), Some(value)) {
            return Err(format!("Noncanonical atomic source component {name}"));
        }
    }
    world
        .registry
        .model
        .entity_references(entity)
        .map_err(|errors| serde_json::to_string(&errors).unwrap())?;
    ecs.despawn(id);
    Ok(())
}
fn source_entity(world: &EngineWorld, id: &str) -> Result<Option<EntityDef>, String> {
    let Some(meta) = world.entities.get(id) else {
        return Ok(None);
    };
    let entity_ref = world.ecs.entity(meta.entity);
    let mut present: Vec<&str> = entity_ref
        .archetype()
        .components()
        .iter()
        .copied()
        .filter_map(|component_id| {
            let ty = world.ecs.components().get_info(component_id)?.type_id()?;
            world
                .registry
                .component_names_by_type
                .get(&ty)
                .map(String::as_str)
        })
        .collect();
    present.sort_unstable();
    let mut components = BTreeMap::new();
    for name in present {
        let binding = &world.registry.components[name];
        if let Some(value) = (binding.encode)(&world.ecs, meta.entity)? {
            validate_wire_numbers(&value)?;
            components.insert(name.to_owned(), value);
        }
    }
    Ok(Some(EntityDef {
        label: meta.label.clone(),
        parent: meta.parent.clone(),
        components,
    }))
}
/// Capture only entities that this operation can overwrite or delete.
pub(crate) fn capture_sources(
    world: &EngineWorld,
    payload: &mut AtomicPayload,
    batch: &EntityBatch,
    removed: &BTreeSet<String>,
) -> Result<(), String> {
    let ids = source_ids(batch, removed);
    for id in ids {
        let entity = source_entity(world, &id)?.ok_or("Atomic source entity is not live")?;
        payload.sources.insert(id, entity);
    }
    validate_payload(world, payload, batch, removed)?;
    stage(world, payload)?;
    Ok(())
}
fn stage(
    world: &EngineWorld,
    payload: &AtomicPayload,
) -> Result<BTreeMap<String, PreparedResource>, String> {
    let reg = registry(&world.registry)?;
    for (id, expected) in &payload.sources {
        if !source_entity(world, id)?
            .as_ref()
            .is_some_and(|actual| entity_equivalent(actual, expected))
        {
            return Err("Atomic entity source changed".into());
        }
    }
    let mut staged = BTreeMap::new();
    for write in &payload.resources {
        if !json_equivalent(&world.resource_json(&write.resource)?, &write.expected) {
            return Err(format!(
                "Atomic resource compare-exchange conflict: {}",
                write.resource
            ));
        }
        staged.insert(
            write.resource.clone(),
            canonical_resource(&world.registry, &write.resource, &write.replacement)?,
        );
    }
    let mut publications: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for message in &payload.messages {
        publications
            .entry(&message.channel)
            .or_default()
            .push(message.payload.clone());
    }
    for (name, values) in publications {
        let adapter = reg
            .messages
            .get(name)
            .ok_or("Atomic message channel has not opted in")?;
        staged.insert(name.into(), (adapter.prepare)(world, &values)?);
    }
    Ok(staged)
}
fn check_read_guards(world: &EngineWorld, payload: &AtomicPayload) -> Result<(), String> {
    reservation_guards::check_live(world, &payload.reservation_guards)?;
    components::check_reads(world, &payload.component_guards)?;
    for guard in &payload.resource_guards {
        if !json_equivalent(&world.resource_json(&guard.resource)?, &guard.expected) {
            return Err(format!(
                "Atomic resource read guard conflict: {}",
                guard.resource
            ));
        }
    }
    Ok(())
}
pub(crate) fn apply(
    world: &mut EngineWorld,
    batch: EntityBatch,
    payload: AtomicPayload,
    removed: &BTreeSet<String>,
) -> Result<(), String> {
    let prepared = prepare_entities(world, &batch, &payload)?;
    if prepared
        .as_ref()
        .map_or(!removed.is_empty(), |p| p.removed != *removed)
    {
        return Err("Atomic destruction subtree changed".into());
    }
    let staged = stage(world, &payload)?;
    // commit_entity_batch's only fallible operation is its initial relationship
    // deletion preflight. Everything after its first live write is infallible.
    if let Some(prepared) = prepared {
        world.commit_entity_batch(prepared)?;
    }
    for (name, resource) in staged {
        world.replace_resource_by_name(&name, resource);
        world.record_resource_change(&name);
    }
    Ok(())
}
fn contract(registry: &AtomicRegistry) -> Value {
    let mut value = json!({"version":1,"boundary":"existing_next_unpaused_deferred_boundary","order":"shared_ticket_ascending",
        "sources":"exact_canonical_entity_preimages_and_resource_value_cas","validation":"scene_and_registered_pure_codecs_only",
        "publication":"all_preflight_before_entity_resource_message_commit","resources":registry.resources,
        "messages":registry.messages.keys().collect::<Vec<_>>(),
        "read_guards":{"comparison":"exact_semantic_json_prebatch_value","writes":"none",
            "resource_guards_plus_writes":MAX_ATOMIC_RESOURCE_WRITES,"component_guards_plus_writes":MAX_ATOMIC_COMPONENT_WRITES,
            "component_endpoints":"target_incarnation_only","duplicates":"reject_guard_or_write_same_key"},
        "limits":{"resource_kinds":MAX_ATOMIC_RESOURCES,"resource_writes":MAX_ATOMIC_RESOURCE_WRITES,
            "publications":MAX_ATOMIC_PUBLICATIONS,"resource_value_bytes":MAX_ATOMIC_RESOURCE_BYTES,
            "pending_bytes":crate::deferred_commands::MAX_DEFERRED_BYTES,"tickets":crate::deferred_commands::MAX_DEFERRED_COMMANDS}});
    if !registry.components.is_empty() {
        value["components"] = json!({"kinds":registry.components,"conflict":"touched_component_exact_value_only",
            "absence":"tagged_absent_or_present_including_null","merge":"current_untouched_entity_fields",
            "max_kinds":MAX_ATOMIC_COMPONENTS,"max_writes":MAX_ATOMIC_COMPONENT_WRITES,"value_bytes":MAX_ATOMIC_COMPONENT_BYTES});
    }
    if registry.reservation_guards {
        value["reservation_guards"] = json!({"max_guards":MAX_ATOMIC_RESERVATION_GUARDS,
            "comparison":"exact_request_still_live_and_granted_at_admission_and_precommit",
            "restore":"validate_history_without_live_check", "consumption":"none",
            "permissions":["$reservations","$scopes","$entities"]});
    }
    value
}
fn refresh_descriptor(builder: &mut EngineBuilder) {
    let descriptor = contract(builder.registry.atomic_commands.as_ref().unwrap());
    builder
        .registry
        .resources
        .get_mut(crate::deferred_commands::DEFERRED_COMMANDS)
        .unwrap()
        .descriptor["atomic_command_contract"] = descriptor;
}
pub(crate) fn include_catalog(registry: &Registry, catalog: &mut Value) {
    if let Some(atomic) = &registry.atomic_commands {
        catalog["atomic_commands"] = contract(atomic);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deferred_commands::{DEFERRED_COMMANDS, DeferredCommandsPlugin};
    const SCENE: &str = "ac120000-0000-4000-8000-000000000000";
    const OWNER: &str = "ac120000-0000-4000-8000-000000000001";
    #[test]
    fn numeric_json_equivalence_matches_transport_hash_without_rounding_or_shape_changes() {
        let adjacent = f64::from_bits(0.125_f64.to_bits() + 1);
        let cases = [
            (json!(1), json!(1.0), true),
            (json!(-0.0), json!(0), true),
            (
                json!(9_007_199_254_740_991_u64),
                json!(9_007_199_254_740_991.0_f64),
                true,
            ),
            (
                json!({"nested":[1,-0.0,{"value":2.0}]}),
                json!({"nested":[1.0,0,{"value":2}]}),
                true,
            ),
            (json!(0.125), json!(adjacent), false),
            (
                json!({"value":1}),
                json!({"value":1.0,"default":false}),
                false,
            ),
            (json!([1]), json!([1.0, null]), false),
            (json!("1"), json!(1), false),
            (json!(false), json!(0), false),
        ];
        for (left, right, equivalent) in cases {
            assert_eq!(json_equivalent(&left, &right), equivalent);
            assert_eq!(
                canonical_hash(&left).unwrap() == canonical_hash(&right).unwrap(),
                equivalent
            );
        }
        assert!(!optional_json_equivalent(None, Some(&Value::Null)));
        let original = entity();
        let mut transported = original.clone();
        transported
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([0, 0, 0]);
        assert!(entity_equivalent(&original, &transported));
        transported.label.push('!');
        assert!(!entity_equivalent(&original, &transported));
    }
    #[derive(Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Counter {
        value: u32,
        #[serde(default)]
        enabled: bool,
    }
    #[derive(Clone, Serialize, Deserialize)]
    struct Notice {
        value: u32,
    }
    impl Message for Notice {
        const NAME: &'static str = "fixture.atomic_notice@1";
        fn validate(&self) -> Result<(), String> {
            Ok(())
        }
    }
    fn counter_valid(value: &Counter) -> Result<(), String> {
        if value.value <= 100 {
            Ok(())
        } else {
            Err("counter too large".into())
        }
    }
    fn entity() -> EntityDef {
        EntityDef {
            label: "Atomic source".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform::default()),
            )]),
        }
    }
    fn builder() -> EngineBuilder {
        let mut b = EngineBuilder::new();
        b.add_plugin(DeferredCommandsPlugin).unwrap();
        b.add_plugin(AtomicCommandsPlugin).unwrap();
        b.register_resource(
            "fixture.atomic_counter@1",
            Counter {
                value: 2,
                enabled: false,
            },
            counter_valid,
        )
        .unwrap();
        b.enable_atomic_resource::<Counter>().unwrap();
        b.register_message::<Notice>().unwrap();
        b.enable_atomic_message::<Notice>().unwrap();
        b
    }
    fn engine() -> Engine {
        builder()
            .build(
                Scene {
                    schema_version: 1,
                    id: SCENE.into(),
                    label: "Atomic unit".into(),
                    entities: BTreeMap::from([(OWNER.into(), entity())]),
                },
                9,
            )
            .unwrap()
    }
    #[test]
    fn registration_failures_are_atomic_and_legacy_contract_stays_unextended() {
        let mut b = EngineBuilder::new();
        let before = b.catalog();
        assert!(b.add_plugin(AtomicCommandsPlugin).is_err());
        assert!(b.enable_atomic_resource::<Counter>().is_err());
        assert_eq!(b.catalog(), before);
        b.add_plugin(DeferredCommandsPlugin).unwrap();
        let legacy = b.catalog();
        assert!(legacy.get("atomic_commands").is_none());
        assert!(
            legacy["resources"][DEFERRED_COMMANDS]
                .get("atomic_command_contract")
                .is_none()
        );
        b.add_plugin(AtomicCommandsPlugin).unwrap();
        let before = b.catalog();
        assert!(b.add_plugin(AtomicCommandsPlugin).is_err());
        assert!(b.enable_atomic_resource::<Counter>().is_err());
        assert!(
            b.enable_atomic_resource::<entity_lifecycle::EntityLifecycle>()
                .is_err()
        );
        assert!(b.enable_atomic_message::<Notice>().is_err());
        assert_eq!(b.catalog(), before);
        b.register_message::<Notice>().unwrap();
        let before = b.catalog();
        assert!(
            b.enable_atomic_resource::<crate::messages::SubscriptionId>()
                .is_err()
        );
        assert_eq!(b.catalog(), before);
        b.enable_atomic_message::<Notice>().unwrap();
        let before = b.catalog();
        assert!(b.enable_atomic_message::<Notice>().is_err());
        assert_eq!(b.catalog(), before);
        let complete = builder().catalog();
        assert_eq!(
            complete["atomic_commands"],
            complete["resources"][DEFERRED_COMMANDS]["atomic_command_contract"]
        );
    }
    #[test]
    fn source_validation_is_bounded_canonical_and_independent_of_current_liveness() {
        let e = engine();
        let w = e.world();
        let batch = EntityBatch {
            replace: BTreeMap::from([(OWNER.into(), entity())]),
            ..Default::default()
        };
        let removed = BTreeSet::new();
        let mut payload = AtomicPayload {
            sources: BTreeMap::from([(OWNER.into(), entity())]),
            resources: vec![],
            messages: vec![],
            components: vec![],
            resource_guards: vec![],
            component_guards: vec![],
            reservation_guards: vec![],
        };
        validate_payload(w, &payload, &batch, &removed).unwrap();
        payload.sources.get_mut(OWNER).unwrap().label = "Historical source differs".into();
        validate_payload(w, &payload, &batch, &removed).unwrap();
        assert!(stage(w, &payload).is_err());
        for label in [
            "".into(),
            "\n".into(),
            "x".repeat(engine_model::MAX_LABEL_CHARS + 1),
        ] {
            payload.sources.get_mut(OWNER).unwrap().label = label;
            assert!(validate_payload(w, &payload, &batch, &removed).is_err());
        }
        payload.sources.insert(OWNER.into(), entity());
        payload.sources.get_mut(OWNER).unwrap().parent = Some("not-a-uuid".into());
        assert!(validate_payload(w, &payload, &batch, &removed).is_err());
        payload.sources.insert(OWNER.into(), entity());
        payload
            .sources
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([0, 0, 0]);
        validate_payload(w, &payload, &batch, &removed).unwrap();
        stage(w, &payload).unwrap();
        payload.sources.clear();
        assert!(validate_shape(&payload, &batch, &removed).is_err());
    }
    #[test]
    fn stale_cas_is_restorable_but_noncanonical_or_repeated_payload_is_rejected() {
        let e = engine();
        let w = e.world();
        let batch = EntityBatch::default();
        let removed = BTreeSet::new();
        let mut payload = AtomicPayload {
            sources: BTreeMap::new(),
            resources: vec![ResourceCas {
                resource: "fixture.atomic_counter@1".into(),
                expected: json!({"value":3,"enabled":false}),
                replacement: json!({"value":4,"enabled":false}),
            }],
            messages: vec![],
            components: vec![],
            resource_guards: vec![],
            component_guards: vec![],
            reservation_guards: vec![],
        };
        validate_payload(w, &payload, &batch, &removed).unwrap();
        assert!(stage(w, &payload).is_err());
        payload.resources[0].expected = json!({"value":2});
        assert!(validate_payload(w, &payload, &batch, &removed).is_err());
        payload.resources[0].expected = json!({"value":2,"enabled":false});
        payload.resources[0].replacement = json!({"value":101,"enabled":false});
        assert!(validate_payload(w, &payload, &batch, &removed).is_err());
        payload.resources[0].replacement = json!({"value":4,"enabled":false});
        payload.resources.push(payload.resources[0].clone());
        assert!(validate_shape(&payload, &batch, &removed).is_err());
    }
    #[test]
    fn resource_read_guards_preserve_state_and_reject_duplicate_read_write_orders() {
        let engine = engine();
        let world = engine.world();
        let observed = world.observe_atomic_resource::<Counter>().unwrap();
        let before = world.resource_json("fixture.atomic_counter@1").unwrap();
        let mut reads = AtomicCommandBatch::default();
        reads.guard_resource(world, &observed).unwrap();
        assert_eq!(
            reads.required_read_names().collect::<Vec<_>>(),
            vec!["fixture.atomic_counter@1"]
        );
        assert!(reads.required_write_names().next().is_none());
        let captured = serde_json::to_value(&reads).unwrap();
        assert!(reads.guard_resource(world, &observed).is_err());
        assert!(
            reads
                .compare_exchange_resource(
                    world,
                    &observed,
                    Counter {
                        value: 3,
                        enabled: false
                    }
                )
                .is_err()
        );
        assert_eq!(serde_json::to_value(&reads).unwrap(), captured);
        let mut writes = AtomicCommandBatch::default();
        writes
            .compare_exchange_resource(
                world,
                &observed,
                Counter {
                    value: 3,
                    enabled: false,
                },
            )
            .unwrap();
        let captured = serde_json::to_value(&writes).unwrap();
        assert!(writes.guard_resource(world, &observed).is_err());
        assert_eq!(serde_json::to_value(&writes).unwrap(), captured);
        let (batch, mut payload) = reads.into_parts();
        validate_payload(world, &payload, &batch, &BTreeSet::new()).unwrap();
        assert!(prepare_entities(world, &batch, &payload).unwrap().is_none());
        assert!(stage(world, &payload).unwrap().is_empty());
        assert_eq!(
            world.resource_json("fixture.atomic_counter@1").unwrap(),
            before
        );
        payload.resource_guards[0].expected = json!({"value":3,"enabled":false});
        validate_payload(world, &payload, &batch, &BTreeSet::new()).unwrap();
        assert!(prepare_entities(world, &batch, &payload).is_err());
        payload.resource_guards[0].expected = json!({"value":2});
        assert!(validate_payload(world, &payload, &batch, &BTreeSet::new()).is_err());
        let empty = serde_json::to_value(AtomicCommandBatch::default()).unwrap();
        assert!(empty.get("resource_guards").is_none());
        assert!(empty.get("component_guards").is_none());
    }
    #[test]
    fn resource_read_shape_shares_write_capacity_and_keys() {
        let payload = AtomicPayload {
            sources: BTreeMap::new(),
            resources: vec![ResourceCas {
                resource: "fixture.write@1".into(),
                expected: json!(0),
                replacement: json!(1),
            }],
            messages: vec![],
            components: vec![],
            component_guards: vec![],
            reservation_guards: vec![],
            resource_guards: (0..MAX_ATOMIC_RESOURCE_WRITES - 1)
                .map(|index| ResourceGuard {
                    resource: format!("fixture.read{index}@1"),
                    expected: json!(0),
                })
                .collect(),
        };
        validate_shape(&payload, &EntityBatch::default(), &BTreeSet::new()).unwrap();
        let mut over = payload.clone();
        over.resource_guards.push(ResourceGuard {
            resource: "fixture.extra@1".into(),
            expected: json!(0),
        });
        assert!(validate_shape(&over, &EntityBatch::default(), &BTreeSet::new()).is_err());
        let mut duplicate = payload;
        duplicate.resource_guards[0].resource = "fixture.write@1".into();
        assert!(validate_shape(&duplicate, &EntityBatch::default(), &BTreeSet::new()).is_err());
    }
    #[test]
    fn legacy_pending_wire_omits_atomic_and_observation_retyping_is_rejected() {
        let mut e = engine();
        e = e
            .edited_candidate(|w| {
                let owner = w.entity_lifetime(OWNER).unwrap();
                w.defer_entity_batch(&owner, EntityBatch::default())?;
                let observed = w.observe_atomic_resource::<Counter>()?;
                let mut wire = serde_json::to_value(observed).unwrap();
                wire["resource"] = json!("fixture.other@1");
                let forged: AtomicResourceObservation<Counter> =
                    serde_json::from_value(wire).unwrap();
                let mut batch = AtomicCommandBatch::default();
                assert!(
                    batch
                        .compare_exchange_resource(
                            w,
                            &forged,
                            Counter {
                                value: 3,
                                enabled: false
                            }
                        )
                        .is_err()
                );
                assert!(batch.required_write_names().next().is_none());
                Ok(())
            })
            .unwrap();
        let queue = e.world().resource_json(DEFERRED_COMMANDS).unwrap();
        for pending in queue["pending"].as_object().unwrap().values() {
            assert!(pending.get("atomic").is_none());
        }
    }
}
