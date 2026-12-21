//! Component-specific captured compare/exchange operations. Current untouched
//! entity fields are merged only into the transient structural candidate.
use super::*;

pub const MAX_ATOMIC_COMPONENTS: usize = 64;
pub const MAX_ATOMIC_COMPONENT_WRITES: usize = 128;
pub const MAX_ATOMIC_COMPONENT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "presence", rename_all = "snake_case", deny_unknown_fields)]
enum ComponentValue {
    Absent {},
    Present { value: Value },
}
impl ComponentValue {
    fn value(&self) -> Option<&Value> {
        match self {
            Self::Absent {} => None,
            Self::Present { value } => Some(value),
        }
    }
    fn from_option(value: Option<Value>) -> Self {
        match value {
            None => Self::Absent {},
            Some(value) => Self::Present { value },
        }
    }
}
/// An explicitly present or absent component on one captured entity incarnation.
#[derive(Serialize, Deserialize)]
#[serde(bound = "", deny_unknown_fields)]
pub struct AtomicComponentObservation<T> {
    scene_id: String,
    component: String,
    target: EntityLifetime,
    expected: ComponentValue,
    #[serde(skip)]
    marker: PhantomData<fn() -> T>,
}
impl<T> Clone for AtomicComponentObservation<T> {
    fn clone(&self) -> Self {
        Self {
            scene_id: self.scene_id.clone(),
            component: self.component.clone(),
            target: self.target.clone(),
            expected: self.expected.clone(),
            marker: PhantomData,
        }
    }
}
impl<T> std::fmt::Debug for AtomicComponentObservation<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AtomicComponentObservation")
            .field("scene_id", &self.scene_id)
            .field("component", &self.component)
            .field("target", &self.target)
            .field("expected", &self.expected)
            .finish()
    }
}
impl<T> AtomicComponentObservation<T> {
    pub fn component_name(&self) -> &str {
        &self.component
    }
    pub fn target(&self) -> &EntityLifetime {
        &self.target
    }
    pub fn value(&self) -> Option<&Value> {
        self.expected.value()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ComponentWrite {
    target: EntityLifetime,
    component: String,
    expected: ComponentValue,
    replacement: ComponentValue,
}
impl ComponentWrite {
    pub(super) fn target_entity(&self) -> &str {
        &self.target.entity_id
    }
    pub(super) fn component_name(&self) -> &str {
        &self.component
    }
    pub(super) fn is_removal(&self) -> bool {
        matches!(self.replacement, ComponentValue::Absent {})
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ComponentGuard {
    target: EntityLifetime,
    component: String,
    expected: ComponentValue,
}
fn component_name<T: Component>(reg: &Registry) -> Result<&str, String> {
    let atomic = registry(reg)?;
    let name = reg
        .component_names_by_type
        .get(&TypeId::of::<T>())
        .ok_or("Unregistered atomic component Rust type")?;
    if !atomic.components.contains(name) {
        return Err("Component has not opted into atomic commands".into());
    }
    Ok(name)
}
impl EngineBuilder {
    pub fn enable_atomic_component<T: Component>(&mut self) -> Result<&mut Self, String> {
        let atomic = registry(&self.registry)?;
        let name = self
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
            .ok_or("Register the component before atomic opt-in")?
            .clone();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("Invalid atomic component name".into());
        }
        if atomic.components.len() >= MAX_ATOMIC_COMPONENTS || atomic.components.contains(&name) {
            return Err(
                "Atomic component registration capacity reached or component repeated".into(),
            );
        }
        let needs_scratch = normalization_needs_scratch::<T>();
        let atomic = self.registry.atomic_commands.as_mut().unwrap();
        if needs_scratch {
            atomic.component_scratch.insert(name.clone());
        }
        atomic.components.insert(name);
        refresh_descriptor(self);
        Ok(self)
    }
}
fn normalization_needs_scratch<T: Component>() -> bool {
    if T::on_add().is_some()
        || T::on_insert().is_some()
        || T::on_discard().is_some()
        || T::on_remove().is_some()
        || T::on_despawn().is_some()
    {
        return true;
    }
    // Component registration discovers recursive requirements without inserting
    // a value or running insertion hooks. Do this once at explicit opt-in, never
    // for default registries or per capture/validation.
    let mut metadata = EcsWorld::new();
    let component = metadata.register_component::<T>();
    metadata
        .components()
        .get_info(component)
        .unwrap()
        .required_components()
        .iter_ids()
        .next()
        .is_some()
}
impl EngineWorld {
    pub fn observe_atomic_component<T: Component>(
        &self,
        target: &EntityLifetime,
    ) -> Result<AtomicComponentObservation<T>, String> {
        let name = component_name::<T>(&self.registry)?;
        if self.entity_lifetime(&target.entity_id).as_ref() != Some(target) {
            return Err("Atomic component target incarnation is not live".into());
        }
        let expected = current(self, target, name)?;
        if let Some(value) = expected.value() {
            canonical(self, name, value)?;
        }
        Ok(AtomicComponentObservation {
            scene_id: self.scene_id.clone(),
            component: name.into(),
            target: target.clone(),
            expected,
            marker: PhantomData,
        })
    }
}
impl AtomicCommandBatch {
    /// Require captured presence/absence and value on this target incarnation
    /// before the batch, without writing it. Guard/write key overlap is rejected.
    pub fn guard_component<T: Component>(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicComponentObservation<T>,
    ) -> Result<&mut Self, String> {
        let name = component_name::<T>(&world.registry)?;
        if expected.scene_id != world.scene_id
            || expected.component != name
            || !valid_target(&expected.target)
        {
            return Err(
                "Atomic component observation belongs to another scene, type or target".into(),
            );
        }
        self.check_component_key(name, &expected.target.entity_id)?;
        if let Some(value) = expected.expected.value() {
            canonical(world, name, value)?;
        }
        self.component_guards.push(ComponentGuard {
            target: expected.target.clone(),
            component: name.into(),
            expected: expected.expected.clone(),
        });
        Ok(self)
    }
    fn check_component_key(&self, name: &str, target: &str) -> Result<(), String> {
        if self.components.len() + self.component_guards.len() >= MAX_ATOMIC_COMPONENT_WRITES
            || self
                .components
                .iter()
                .any(|write| write.target.entity_id == target && write.component == name)
            || self
                .component_guards
                .iter()
                .any(|guard| guard.target.entity_id == target && guard.component == name)
        {
            return Err(
                "Atomic component operation capacity reached or target component repeated".into(),
            );
        }
        Ok(())
    }
    pub fn insert_component<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicComponentObservation<T>,
        value: T,
    ) -> Result<&mut Self, String> {
        if expected.expected.value().is_some() {
            return Err("Atomic component insert requires observed absence".into());
        }
        self.write_component(
            world,
            expected,
            Some(serde_json::to_value(value).map_err(|e| e.to_string())?),
        )
    }
    pub fn replace_component<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicComponentObservation<T>,
        value: T,
    ) -> Result<&mut Self, String> {
        if expected.expected.value().is_none() {
            return Err("Atomic component replace requires observed presence".into());
        }
        self.write_component(
            world,
            expected,
            Some(serde_json::to_value(value).map_err(|e| e.to_string())?),
        )
    }
    pub fn remove_component<T: Component<Mutability = Mutable>>(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicComponentObservation<T>,
    ) -> Result<&mut Self, String> {
        if expected.expected.value().is_none() {
            return Err("Atomic component remove requires observed presence".into());
        }
        self.write_component(world, expected, None)
    }
    fn write_component<T: Component>(
        &mut self,
        world: &EngineWorld,
        expected: &AtomicComponentObservation<T>,
        replacement: Option<Value>,
    ) -> Result<&mut Self, String> {
        let name = component_name::<T>(&world.registry)?;
        if expected.scene_id != world.scene_id
            || expected.component != name
            || !valid_target(&expected.target)
        {
            return Err(
                "Atomic component observation belongs to another scene, type or target".into(),
            );
        }
        self.check_component_key(name, &expected.target.entity_id)?;
        if let Some(value) = expected.expected.value() {
            canonical(world, name, value)?;
        }
        let replacement = match replacement {
            Some(value) => ComponentValue::Present {
                value: normalize(world, name, value)?,
            },
            None => ComponentValue::Absent {},
        };
        self.components.push(ComponentWrite {
            target: expected.target.clone(),
            component: name.into(),
            expected: expected.expected.clone(),
            replacement,
        });
        Ok(self)
    }
}
fn valid_target(target: &EntityLifetime) -> bool {
    target.generation <= MAX_TICK && engine_model::is_canonical_uuid(&target.entity_id)
}
fn value_bounds(value: &Value) -> Result<(), String> {
    validate_wire_numbers(value)?;
    if crate::canonical_hash::json_byte_len(value)? > MAX_ATOMIC_COMPONENT_BYTES {
        return Err("Atomic component value exceeds 64 KiB".into());
    }
    Ok(())
}
fn normalize(world: &EngineWorld, name: &str, value: Value) -> Result<Value, String> {
    if !registry(&world.registry)?.components.contains(name) {
        return Err("Component has not opted into atomic commands".into());
    }
    value_bounds(&value)?;
    if !world
        .registry
        .model
        .validate_component(name, &value)
        .is_empty()
    {
        return Err(format!("Invalid atomic component payload {name}"));
    }
    let binding = world
        .registry
        .components
        .get(name)
        .ok_or("Missing atomic component runtime codec")?;
    let result = if registry(&world.registry)?.component_scratch.contains(name) {
        // Preserve the established detached-insertion semantics for hooks and
        // required components, which can affect the inserted value.
        let mut ecs = EcsWorld::new();
        let entity = ecs.spawn_empty().id();
        (binding.insert)(&mut ecs, entity, value)?;
        (binding.encode)(&ecs, entity)?
            .ok_or("Atomic component codec omitted its inserted value")?
    } else {
        // For plain components the fixed binder performs exactly this serde
        // roundtrip. Final candidate insertion still follows the full ECS path.
        (binding.normalize)(value)?
    };
    value_bounds(&result)?;
    if !world
        .registry
        .model
        .validate_component(name, &result)
        .is_empty()
    {
        return Err(format!("Invalid canonical atomic component payload {name}"));
    }
    Ok(result)
}
fn canonical(world: &EngineWorld, name: &str, value: &Value) -> Result<(), String> {
    if !json_equivalent(&normalize(world, name, value.clone())?, value) {
        return Err("Atomic component payload is not codec-canonical".into());
    }
    Ok(())
}
fn current(
    world: &EngineWorld,
    target: &EntityLifetime,
    name: &str,
) -> Result<ComponentValue, String> {
    let entity = world
        .entities
        .get(&target.entity_id)
        .ok_or("Atomic component target is not live")?
        .entity;
    let binding = world
        .registry
        .components
        .get(name)
        .ok_or("Missing atomic component runtime codec")?;
    Ok(ComponentValue::from_option((binding.encode)(
        &world.ecs, entity,
    )?))
}
pub(super) fn validate_shape(
    writes: &[ComponentWrite],
    batch: &EntityBatch,
    removed: &BTreeSet<String>,
) -> Result<(), String> {
    if writes.is_empty() {
        return Ok(());
    }
    if writes.len() > MAX_ATOMIC_COMPONENT_WRITES {
        return Err("Atomic component operation capacity exceeded".into());
    }
    let mut pairs = BTreeSet::new();
    for write in writes {
        if !valid_target(&write.target)
            || write.component.is_empty()
            || write.component.len() > 128
            || !pairs.insert((&write.target.entity_id, &write.component))
            || batch.spawn.contains_key(&write.target.entity_id)
            || batch.replace.contains_key(&write.target.entity_id)
            || removed.contains(&write.target.entity_id)
            || (write.expected.value().is_none() && write.replacement.value().is_none())
        {
            return Err("Invalid, duplicate or overlapping atomic component operation".into());
        }
        for value in write
            .expected
            .value()
            .into_iter()
            .chain(write.replacement.value())
        {
            value_bounds(value)?;
        }
    }
    Ok(())
}
pub(super) fn validate_payload(
    world: &EngineWorld,
    writes: &[ComponentWrite],
) -> Result<(), String> {
    if writes.is_empty() {
        return Ok(());
    }
    let atomic = registry(&world.registry)?;
    for write in writes {
        if !atomic.components.contains(&write.component) {
            return Err("Component has not opted into atomic commands".into());
        }
        for value in write
            .expected
            .value()
            .into_iter()
            .chain(write.replacement.value())
        {
            canonical(world, &write.component, value)?;
        }
    }
    Ok(())
}
pub(super) fn validate_guards(
    writes: &[ComponentWrite],
    guards: &BTreeMap<String, u64>,
) -> Result<(), String> {
    if writes
        .iter()
        .any(|write| guards.get(&write.target.entity_id) != Some(&write.target.generation))
    {
        return Err("Atomic component target does not match its captured incarnation guard".into());
    }
    Ok(())
}
pub(super) fn endpoints(
    world: &EngineWorld,
    writes: &[ComponentWrite],
) -> Result<BTreeSet<String>, String> {
    let mut ids = BTreeSet::new();
    for write in writes {
        ids.insert(write.target.entity_id.clone());
        if let Some(value) = write.replacement.value() {
            let entity = EntityDef {
                label: "Atomic component reference".into(),
                parent: None,
                components: BTreeMap::from([(write.component.clone(), value.clone())]),
            };
            for reference in world
                .registry
                .model
                .entity_references(&entity)
                .map_err(|errors| serde_json::to_string(&errors).unwrap())?
            {
                ids.insert(reference.entity_id);
            }
        }
    }
    Ok(ids)
}
pub(super) fn materialize(
    world: &EngineWorld,
    batch: &EntityBatch,
    writes: &[ComponentWrite],
) -> Result<EntityBatch, String> {
    let mut effective = batch.clone();
    for write in writes {
        if world.entity_lifetime(&write.target.entity_id).as_ref() != Some(&write.target) {
            return Err("Atomic component target incarnation is not live".into());
        }
        let actual = current(world, &write.target, &write.component)?;
        if !optional_json_equivalent(actual.value(), write.expected.value()) {
            return Err(format!(
                "Atomic component compare-exchange conflict: {}",
                write.component
            ));
        }
        if let std::collections::btree_map::Entry::Vacant(entry) =
            effective.replace.entry(write.target.entity_id.clone())
        {
            entry.insert(
                source_entity(world, &write.target.entity_id)?
                    .ok_or("Atomic component target is not live")?,
            );
        }
        let entity = effective.replace.get_mut(&write.target.entity_id).unwrap();
        match write.replacement.value() {
            Some(value) => {
                entity
                    .components
                    .insert(write.component.clone(), value.clone());
            }
            None => {
                entity.components.remove(&write.component);
            }
        }
    }
    Ok(effective)
}
pub(super) fn read_names(reads: &[ComponentGuard]) -> impl Iterator<Item = &str> {
    reads.iter().map(|guard| guard.component.as_str())
}
pub(super) fn read_endpoints(reads: &[ComponentGuard]) -> BTreeSet<String> {
    reads
        .iter()
        .map(|guard| guard.target.entity_id.clone())
        .collect()
}
pub(super) fn validate_read_shape(
    reads: &[ComponentGuard],
    writes: &[ComponentWrite],
) -> Result<(), String> {
    if reads.is_empty() {
        return Ok(());
    }
    if reads.len() + writes.len() > MAX_ATOMIC_COMPONENT_WRITES {
        return Err("Atomic component operation capacity exceeded".into());
    }
    let mut pairs: BTreeSet<_> = writes
        .iter()
        .map(|write| (&write.target.entity_id, &write.component))
        .collect();
    for guard in reads {
        if !valid_target(&guard.target)
            || guard.component.is_empty()
            || guard.component.len() > 128
            || !pairs.insert((&guard.target.entity_id, &guard.component))
        {
            return Err("Invalid or repeated atomic component read guard".into());
        }
        if let Some(value) = guard.expected.value() {
            value_bounds(value)?;
        }
    }
    Ok(())
}
pub(super) fn validate_read_payload(
    world: &EngineWorld,
    reads: &[ComponentGuard],
) -> Result<(), String> {
    if reads.is_empty() {
        return Ok(());
    }
    let atomic = registry(&world.registry)?;
    for guard in reads {
        if !atomic.components.contains(&guard.component) {
            return Err("Component has not opted into atomic commands".into());
        }
        if let Some(value) = guard.expected.value() {
            canonical(world, &guard.component, value)?;
        }
    }
    Ok(())
}
pub(super) fn validate_read_guards(
    reads: &[ComponentGuard],
    guards: &BTreeMap<String, u64>,
) -> Result<(), String> {
    if reads
        .iter()
        .any(|guard| guards.get(&guard.target.entity_id) != Some(&guard.target.generation))
    {
        return Err(
            "Atomic component read target does not match its captured incarnation guard".into(),
        );
    }
    Ok(())
}
pub(super) fn check_reads(world: &EngineWorld, reads: &[ComponentGuard]) -> Result<(), String> {
    for guard in reads {
        if world.entity_lifetime(&guard.target.entity_id).as_ref() != Some(&guard.target) {
            return Err("Atomic component read target incarnation is not live".into());
        }
        let actual = current(world, &guard.target, &guard.component)?;
        if !optional_json_equivalent(actual.value(), guard.expected.value()) {
            return Err(format!(
                "Atomic component read guard conflict: {}",
                guard.component
            ));
        }
    }
    Ok(())
}
pub(super) fn write_names(writes: &[ComponentWrite]) -> impl Iterator<Item = &str> {
    writes.iter().map(|write| write.component.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    const TARGET: &str = "ac130000-0000-4000-8000-000000000001";
    #[derive(Component, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CodecFields {
        value: u32,
        #[serde(default)]
        enabled: bool,
    }
    #[derive(Component, Clone, Serialize, Deserialize)]
    #[serde(transparent)]
    struct CodecNullable(Option<u32>);
    #[derive(Component, Clone, Serialize, Deserialize)]
    #[component(on_insert = mutate_inserted)]
    #[serde(transparent)]
    struct CodecHooked(u32);
    fn mutate_inserted(
        mut world: bevy_ecs::world::DeferredWorld,
        context: bevy_ecs::lifecycle::HookContext,
    ) {
        world.get_mut::<CodecHooked>(context.entity).unwrap().0 += 7;
    }
    #[derive(Component, Default, Clone, Serialize, Deserialize)]
    struct CodecRequired;
    #[derive(Component, Clone, Serialize, Deserialize)]
    #[require(CodecRequired)]
    #[serde(transparent)]
    struct CodecWithRequired(u32);
    fn normalization_engine() -> Engine {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(crate::deferred_commands::DeferredCommandsPlugin)
            .unwrap();
        builder.add_plugin(AtomicCommandsPlugin).unwrap();
        builder
            .register_component::<CodecFields>("fixture.codec_fields@1", json!({}), |_| Ok(()))
            .unwrap();
        builder
            .register_component::<CodecNullable>("fixture.codec_nullable@1", json!({}), |_| Ok(()))
            .unwrap();
        builder
            .register_component::<CodecHooked>("fixture.codec_hooked@1", json!({}), |_| Ok(()))
            .unwrap();
        builder
            .register_component::<CodecRequired>("fixture.codec_required@1", json!({}), |_| Ok(()))
            .unwrap();
        builder
            .register_component::<CodecWithRequired>(
                "fixture.codec_with_required@1",
                json!({}),
                |_| Ok(()),
            )
            .unwrap();
        builder.enable_atomic_component::<Transform>().unwrap();
        builder.enable_atomic_component::<CodecFields>().unwrap();
        builder.enable_atomic_component::<CodecNullable>().unwrap();
        builder.enable_atomic_component::<CodecHooked>().unwrap();
        builder
            .enable_atomic_component::<CodecWithRequired>()
            .unwrap();
        builder
            .build(
                Scene {
                    schema_version: 1,
                    id: "ac130000-0000-4000-8000-000000000000".into(),
                    label: "Normalization unit".into(),
                    entities: BTreeMap::new(),
                },
                3,
            )
            .unwrap()
    }
    fn inserted_codec(binding: &ComponentBinding, value: Value) -> Result<Value, String> {
        let mut ecs = EcsWorld::new();
        let entity = ecs.spawn_empty().id();
        (binding.insert)(&mut ecs, entity, value)?;
        (binding.encode)(&ecs, entity)?.ok_or("Missing inserted component".into())
    }
    #[test]
    fn plain_normalization_matches_insertion_for_fields_defaults_null_and_invalid_values() {
        let engine = normalization_engine();
        let world = engine.world();
        for (name, wire) in [
            ("engine.transform3d@1", json!(Transform::default())),
            ("fixture.codec_fields@1", json!({"value":3,"enabled":true})),
            ("fixture.codec_fields@1", json!({"value":3})),
            ("fixture.codec_nullable@1", Value::Null),
            ("fixture.codec_nullable@1", json!(4)),
        ] {
            assert!(
                !registry(&world.registry)
                    .unwrap()
                    .component_scratch
                    .contains(name)
            );
            let binding = &world.registry.components[name];
            let expected = inserted_codec(binding, wire.clone()).unwrap();
            assert!(json_equivalent(
                &(binding.normalize)(wire.clone()).unwrap(),
                &expected
            ));
            assert!(json_equivalent(
                &normalize(world, name, wire).unwrap(),
                &expected
            ));
        }
        for (name, wire) in [
            ("engine.transform3d@1", json!({"translation":[0,0]})),
            ("fixture.codec_fields@1", json!({"value":-1})),
            ("fixture.codec_fields@1", json!({"enabled":false})),
            ("fixture.codec_fields@1", json!({"value":3,"extra":true})),
            ("fixture.codec_nullable@1", json!("bad")),
        ] {
            let binding = &world.registry.components[name];
            assert!(inserted_codec(binding, wire.clone()).is_err());
            assert!((binding.normalize)(wire.clone()).is_err());
            assert!(normalize(world, name, wire).is_err());
        }
    }
    #[test]
    fn hooked_and_required_components_keep_detached_insertion_normalization() {
        let engine = normalization_engine();
        let world = engine.world();
        for name in ["fixture.codec_hooked@1", "fixture.codec_with_required@1"] {
            assert!(
                registry(&world.registry)
                    .unwrap()
                    .component_scratch
                    .contains(name)
            );
            let expected = inserted_codec(&world.registry.components[name], json!(4)).unwrap();
            assert!(json_equivalent(
                &normalize(world, name, json!(4)).unwrap(),
                &expected
            ));
        }
        assert_eq!(
            normalize(world, "fixture.codec_hooked@1", json!(4)).unwrap(),
            json!(11)
        );
        assert_eq!(
            (world.registry.components["fixture.codec_hooked@1"].normalize)(json!(4)).unwrap(),
            json!(4)
        );
        let mut ecs = EcsWorld::new();
        let entity = ecs.spawn_empty().id();
        (world.registry.components["fixture.codec_with_required@1"].insert)(
            &mut ecs,
            entity,
            json!(4),
        )
        .unwrap();
        assert!(ecs.get::<CodecRequired>(entity).is_some());
    }
    fn write() -> ComponentWrite {
        ComponentWrite {
            target: EntityLifetime {
                entity_id: TARGET.into(),
                generation: 0,
            },
            component: "fixture.nullable@1".into(),
            expected: ComponentValue::Absent {},
            replacement: ComponentValue::Present { value: Value::Null },
        }
    }
    #[test]
    fn tagged_absence_is_strict_and_distinct_from_present_null() {
        let absent: ComponentValue = serde_json::from_value(json!({"presence":"absent"})).unwrap();
        let present: ComponentValue =
            serde_json::from_value(json!({"presence":"present","value":null})).unwrap();
        assert!(absent.value().is_none());
        assert_eq!(present.value(), Some(&Value::Null));
        for invalid in [
            json!({"presence":"absent","value":null}),
            json!({"presence":"present"}),
            json!({"presence":"present","value":null,"extra":true}),
            Value::Null,
        ] {
            assert!(serde_json::from_value::<ComponentValue>(invalid).is_err());
        }
        let wire = serde_json::to_string(&write()).unwrap();
        let restored: ComponentWrite = serde_json::from_str(&wire).unwrap();
        assert!(restored.expected.value().is_none());
        assert_eq!(restored.replacement.value(), Some(&Value::Null));
    }
    #[test]
    fn component_contract_appears_only_after_successful_opt_in() {
        let mut builder = EngineBuilder::new();
        let before = builder.catalog();
        assert!(builder.enable_atomic_component::<Transform>().is_err());
        assert_eq!(builder.catalog(), before);
        builder
            .add_plugin(crate::deferred_commands::DeferredCommandsPlugin)
            .unwrap();
        builder.add_plugin(AtomicCommandsPlugin).unwrap();
        let before = builder.catalog();
        assert!(before["atomic_commands"].get("components").is_none());
        assert!(
            serde_json::to_value(AtomicCommandBatch::default())
                .unwrap()
                .get("components")
                .is_none()
        );
        builder.enable_atomic_component::<Transform>().unwrap();
        let enabled = builder.catalog();
        assert_eq!(
            enabled["atomic_commands"]["components"]["kinds"],
            json!(["engine.transform3d@1"])
        );
        assert_eq!(
            enabled["atomic_commands"],
            enabled["resources"][crate::deferred_commands::DEFERRED_COMMANDS]["atomic_command_contract"]
        );
        assert!(builder.enable_atomic_component::<Transform>().is_err());
        assert_eq!(builder.catalog(), enabled);
    }
    #[test]
    fn component_read_shapes_share_write_keys_and_pin_only_target_endpoints() {
        let operation = write();
        let read = ComponentGuard {
            target: operation.target.clone(),
            component: operation.component.clone(),
            expected: ComponentValue::Present {
                value: json!({"target":"ac130000-0000-4000-8000-000000000099"}),
            },
        };
        assert_eq!(
            read_endpoints(std::slice::from_ref(&read)),
            BTreeSet::from([TARGET.into()])
        );
        validate_read_guards(
            std::slice::from_ref(&read),
            &BTreeMap::from([(TARGET.into(), 0)]),
        )
        .unwrap();
        assert!(
            validate_read_guards(
                std::slice::from_ref(&read),
                &BTreeMap::from([(TARGET.into(), 1)])
            )
            .is_err()
        );
        assert!(
            validate_read_shape(
                std::slice::from_ref(&read),
                std::slice::from_ref(&operation)
            )
            .is_err()
        );
        let mut reads: Vec<_> = (0..MAX_ATOMIC_COMPONENT_WRITES - 1)
            .map(|index| ComponentGuard {
                component: format!("fixture.read{index}@1"),
                ..read.clone()
            })
            .collect();
        validate_read_shape(&reads, std::slice::from_ref(&operation)).unwrap();
        reads.push(ComponentGuard {
            component: "fixture.extra@1".into(),
            ..read
        });
        assert!(validate_read_shape(&reads, &[operation]).is_err());
    }
    #[test]
    fn component_shape_rejects_duplicates_overlaps_and_inexact_incarnation_guards() {
        let operation = write();
        let batch = EntityBatch::default();
        validate_shape(std::slice::from_ref(&operation), &batch, &BTreeSet::new()).unwrap();
        validate_guards(
            std::slice::from_ref(&operation),
            &BTreeMap::from([(TARGET.into(), 0)]),
        )
        .unwrap();
        assert!(
            validate_guards(
                std::slice::from_ref(&operation),
                &BTreeMap::from([(TARGET.into(), 1)])
            )
            .is_err()
        );
        assert!(
            validate_shape(
                &[operation.clone(), operation.clone()],
                &batch,
                &BTreeSet::new()
            )
            .is_err()
        );
        assert!(
            validate_shape(
                std::slice::from_ref(&operation),
                &batch,
                &BTreeSet::from([TARGET.into()])
            )
            .is_err()
        );
        let mut absent_noop = operation;
        absent_noop.replacement = ComponentValue::Absent {};
        assert!(validate_shape(&[absent_noop], &batch, &BTreeSet::new()).is_err());
    }
}
