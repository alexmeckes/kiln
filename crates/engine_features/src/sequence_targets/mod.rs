//! Registered typed property adapters shared by sequencing and authoring.
//! A target selects declared Rust behavior, never an arbitrary JSON write path.
mod builtin;
mod ownership;

use bevy_ecs::{component::Mutable, prelude::Component};
use engine_core::{EngineBuilder, EngineWorld};
use engine_model::{Scene, ValidationContext};
use glam::Quat;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub const SEQUENCE_TARGETS: &str = "engine.sequence_targets@1";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SequenceValueType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Quaternion,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SequenceValue {
    Scalar(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Quaternion([f32; 4]),
}

impl SequenceValue {
    pub fn value_type(&self) -> SequenceValueType {
        match self {
            Self::Scalar(_) => SequenceValueType::Scalar,
            Self::Vec2(_) => SequenceValueType::Vec2,
            Self::Vec3(_) => SequenceValueType::Vec3,
            Self::Vec4(_) => SequenceValueType::Vec4,
            Self::Quaternion(_) => SequenceValueType::Quaternion,
        }
    }
    pub fn values(&self) -> &[f32] {
        match self {
            Self::Scalar(value) => std::slice::from_ref(value),
            Self::Vec2(value) => value,
            Self::Vec3(value) => value,
            Self::Vec4(value) | Self::Quaternion(value) => value,
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self
            .values()
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 100_000.)
        {
            return Err("Sequence values require finite numbers within ±100000".into());
        }
        if let Self::Quaternion(rotation) = self
            && (rotation.iter().map(|v| v * v).sum::<f32>() - 1.).abs() > 0.0001
        {
            return Err("Sequence quaternions must be normalized XYZW values".into());
        }
        Ok(())
    }
    /// All interpolation is scalar arithmetic; rotations use shortest-arc nlerp.
    pub fn interpolate(&self, other: &Self, weight: f32) -> Result<Self, String> {
        if !weight.is_finite() || !(0.0..=1.0).contains(&weight) {
            return Err("Sequence interpolation weight must be within 0..1".into());
        }
        self.interpolate_eased(other, weight)
    }
    /// Extrapolate a bounded easing factor; ordinary blend weights stay in 0..1.
    pub fn interpolate_eased(&self, other: &Self, weight: f32) -> Result<Self, String> {
        self.validate()?;
        other.validate()?;
        if !weight.is_finite() || !(-1.0..=2.0).contains(&weight) {
            return Err("Sequence interpolation weight must be within 0..1".into());
        }
        if self.value_type() != other.value_type() {
            return Err("Sequence interpolation requires matching value types".into());
        }
        // Exact endpoints retain authored/base bits. Re-normalizing a weight-zero
        // quaternion or subtracting large floats would otherwise change a hold.
        if weight == 0. {
            return Ok(self.clone());
        }
        if weight == 1. {
            return Ok(other.clone());
        }
        let mix = |a: f32, b: f32| (a + (b - a) * weight).clamp(-100_000., 100_000.);
        Ok(match (self, other) {
            (Self::Scalar(a), Self::Scalar(b)) => Self::Scalar(mix(*a, *b)),
            (Self::Vec2(a), Self::Vec2(b)) => Self::Vec2(std::array::from_fn(|i| mix(a[i], b[i]))),
            (Self::Vec3(a), Self::Vec3(b)) => Self::Vec3(std::array::from_fn(|i| mix(a[i], b[i]))),
            (Self::Vec4(a), Self::Vec4(b)) => Self::Vec4(std::array::from_fn(|i| mix(a[i], b[i]))),
            (Self::Quaternion(a), Self::Quaternion(b)) => {
                let a = Quat::from_array(*a);
                let mut b = Quat::from_array(*b);
                if a.dot(b) < 0. {
                    b = -b;
                }
                Self::Quaternion((a + (b - a) * weight).normalize().to_array())
            }
            _ => return Err("Sequence interpolation requires matching value types".into()),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct SequenceTarget {
    pub entity_id: String,
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter: Option<String>,
}

impl SequenceTarget {
    pub fn validate(&self) -> Result<(), String> {
        if uuid::Uuid::parse_str(&self.entity_id).is_err()
            || !valid_name(&self.property)
            || self
                .parameter
                .as_ref()
                .is_some_and(|name| !valid_name(name))
        {
            return Err(
                "Sequence targets require an entity UUID and bounded property/parameter names"
                    .into(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceTargetDescriptor {
    pub property: String,
    pub component: String,
    /// Component-relative JSON pointers describing the complete write set. A
    /// parameterized adapter appends its escaped parameter to every pointer.
    pub write_paths: Vec<String>,
    pub value_types: Vec<SequenceValueType>,
    pub parameter: bool,
    pub bounds: Option<[f32; 2]>,
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceTargetInspection {
    pub target: SequenceTarget,
    pub value_type: Option<SequenceValueType>,
    pub current: Option<SequenceValue>,
    pub available: bool,
    pub reason: Option<String>,
    /// Existing ownership is informative: editing that same owner is valid.
    pub sequence_owners: Vec<String>,
}

type ReadWorld =
    Arc<dyn Fn(&EngineWorld, &SequenceTarget) -> Result<SequenceValue, String> + Send + Sync>;
type WriteWorld = Arc<
    dyn Fn(&mut EngineWorld, &SequenceTarget, &SequenceValue) -> Result<(), String> + Send + Sync,
>;
type ValidateWorld =
    Arc<dyn Fn(&EngineWorld, &SequenceTarget, &SequenceValue) -> Result<(), String> + Send + Sync>;
type ReadStaged = Arc<
    dyn Fn(
            &engine_core::ReadWorld<'_>,
            &StagedTargetWrites,
            &SequenceTarget,
        ) -> Result<SequenceValue, String>
        + Send
        + Sync,
>;
type WriteStaged = Arc<
    dyn Fn(
            &engine_core::ReadWorld<'_>,
            &mut StagedTargetWrites,
            &SequenceTarget,
            &SequenceValue,
        ) -> Result<(), String>
        + Send
        + Sync,
>;
type ValidateStaged = Arc<
    dyn Fn(
            &engine_core::ReadWorld<'_>,
            &StagedTargetWrites,
            &SequenceTarget,
            &SequenceValue,
        ) -> Result<(), String>
        + Send
        + Sync,
>;
type ReadScene = Arc<
    dyn Fn(&Scene, &SequenceTarget, Option<&SequenceValue>) -> Result<SequenceValue, String>
        + Send
        + Sync,
>;
type ReadContextScene = Arc<
    dyn Fn(
            &ValidationContext<'_>,
            &SequenceTarget,
            Option<&SequenceValue>,
        ) -> Result<SequenceValue, String>
        + Send
        + Sync,
>;
type Parameters = Arc<dyn Fn(&Value) -> Vec<String> + Send + Sync>;

type StagedWriteFlusher = fn(
    engine_core::EntityHandle,
    Box<dyn std::any::Any + Send>,
    &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String>;

/// Coalesces multiple typed sequence/tween field writes onto the same `(EntityHandle, Component)`
/// within one parallel system execution before committing once via `ParallelWriteBuffer::set_by_handle`.
#[derive(Default)]
pub(crate) struct StagedTargetWrites {
    components: BTreeMap<(usize, std::any::TypeId), Box<dyn std::any::Any + Send>>,
    has_transforms: bool,
    flushers: Vec<(
        engine_core::EntityHandle,
        std::any::TypeId,
        StagedWriteFlusher,
    )>,
}

impl StagedTargetWrites {
    pub(crate) fn get<T: Component>(&self, handle: engine_core::EntityHandle) -> Option<&T> {
        self.components
            .get(&(handle.index(), std::any::TypeId::of::<T>()))
            .and_then(|boxed| boxed.downcast_ref::<T>())
    }

    pub(crate) fn world_matrix(
        &self,
        world: &engine_core::ReadWorld<'_>,
        id: &str,
    ) -> Result<glam::Mat4, String> {
        if !self.has_transforms {
            return world.world_matrix(id);
        }
        let mut chain = Vec::new();
        let mut curr = Some(id);
        while let Some(cur_id) = curr {
            let handle = world.entity_handle(cur_id)?.ok_or("Unknown entity")?;
            if chain.len() > engine_model::MAX_ENTITIES {
                return Err("Hierarchy contains a cycle".into());
            }
            chain.push(handle);
            curr = world.parent_by_handle(handle)?;
        }
        let mut matrix = glam::Mat4::IDENTITY;
        for handle in chain.into_iter().rev() {
            let t = if let Some(t) = self.get::<engine_core::Transform>(handle) {
                Some(t)
            } else {
                world.get_by_handle::<engine_core::Transform>(handle)?
            };
            if let Some(t) = t {
                matrix *= glam::Mat4::from_scale_rotation_translation(
                    glam::Vec3::from_array(t.scale),
                    glam::Quat::from_array(t.rotation),
                    glam::Vec3::from_array(t.translation),
                );
            }
        }
        if !matrix.is_finite() {
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        Ok(matrix)
    }

    fn set<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        handle: engine_core::EntityHandle,
        value: T,
    ) {
        if std::any::TypeId::of::<T>() == std::any::TypeId::of::<engine_core::Transform>() {
            self.has_transforms = true;
        }
        let key = (handle.index(), std::any::TypeId::of::<T>());
        let existed = self.components.insert(key, Box::new(value)).is_some();
        if !existed {
            fn flush_typed<T: Component<Mutability = Mutable> + Serialize>(
                handle: engine_core::EntityHandle,
                boxed: Box<dyn std::any::Any + Send>,
                out: &mut engine_core::ParallelWriteBuffer<'_>,
            ) -> Result<(), String> {
                let value = *boxed
                    .downcast::<T>()
                    .expect("StagedTargetWrites type matches flusher");
                out.set_by_handle(handle, value)
            }
            self.flushers
                .push((handle, std::any::TypeId::of::<T>(), flush_typed::<T>));
        }
    }

    pub(crate) fn commit(
        mut self,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        for (handle, ty, flush) in self.flushers {
            if let Some(boxed) = self.components.remove(&(handle.index(), ty)) {
                flush(handle, boxed, out)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct SequenceTargetAdapter {
    descriptor: SequenceTargetDescriptor,
    read: ReadWorld,
    write: WriteWorld,
    validate_world: ValidateWorld,
    read_staged: ReadStaged,
    write_staged: WriteStaged,
    validate_staged: ValidateStaged,
    scene: ReadScene,
    context_scene: ReadContextScene,
    parameters: Parameters,
    has_custom_ownership: bool,
}

impl SequenceTargetAdapter {
    /// Declare a typed component field. The setter receives a cloned component;
    /// validation precedes publication, so a rejected write leaves it unchanged.
    /// Ownership checks run during scene admission and isolated preparation.
    pub fn component<T>(
        descriptor: SequenceTargetDescriptor,
        read: impl Fn(&T, Option<&str>) -> Result<SequenceValue, String> + Send + Sync + 'static,
        write: impl Fn(&mut T, Option<&str>, &SequenceValue) -> Result<(), String>
        + Send
        + Sync
        + 'static,
        validate: impl Fn(&T) -> Result<(), String> + Send + Sync + 'static,
        ownership: impl Fn(&Scene, &SequenceTarget) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self
    where
        T: Component<Mutability = Mutable> + Clone + Serialize + DeserializeOwned,
    {
        let component = descriptor.component.clone();
        let read = Arc::new(read);
        let write = Arc::new(write);
        let validate = Arc::new(validate);
        let world_read = read.clone();
        let world_write = write.clone();
        let world_validate = validate.clone();
        let check_write = write.clone();
        let check_validate = validate.clone();
        let staged_read = read.clone();
        let staged_write = write.clone();
        let staged_validate = validate.clone();
        let staged_check_write = write.clone();
        let staged_check_validate = validate.clone();
        let ownership = Arc::new(ownership);
        let ctx_ownership = ownership.clone();
        let ctx_component = component.clone();
        let ctx_read = read.clone();
        let ctx_write = write.clone();
        let ctx_validate = validate.clone();
        Self {
            descriptor,
            read: Arc::new(move |world, target| {
                world_read(
                    world
                        .get::<T>(&target.entity_id)
                        .ok_or("Sequence target component is missing")?,
                    target.parameter.as_deref(),
                )
            }),
            write: Arc::new(move |world, target, value| {
                let mut candidate = world
                    .get::<T>(&target.entity_id)
                    .ok_or("Sequence target component is missing")?
                    .clone();
                world_write(&mut candidate, target.parameter.as_deref(), value)?;
                world_validate(&candidate)?;
                world.insert(&target.entity_id, candidate)
            }),
            validate_world: Arc::new(move |world, target, value| {
                let mut candidate = world
                    .get::<T>(&target.entity_id)
                    .ok_or("Sequence target component is missing")?
                    .clone();
                check_write(&mut candidate, target.parameter.as_deref(), value)?;
                check_validate(&candidate)
            }),
            read_staged: Arc::new(move |world, staged, target| {
                let handle = world
                    .entity_handle(&target.entity_id)?
                    .ok_or("Sequence target component is missing")?;
                let current = if let Some(existing) = staged.get::<T>(handle) {
                    existing
                } else {
                    world
                        .get_by_handle::<T>(handle)?
                        .ok_or("Sequence target component is missing")?
                };
                staged_read(current, target.parameter.as_deref())
            }),
            write_staged: Arc::new(move |world, staged, target, value| {
                let handle = world
                    .entity_handle(&target.entity_id)?
                    .ok_or("Sequence target component is missing")?;
                let mut candidate = if let Some(existing) = staged.get::<T>(handle) {
                    existing.clone()
                } else {
                    world
                        .get_by_handle::<T>(handle)?
                        .ok_or("Sequence target component is missing")?
                        .clone()
                };
                staged_write(&mut candidate, target.parameter.as_deref(), value)?;
                staged_validate(&candidate)?;
                staged.set(handle, candidate);
                Ok(())
            }),
            validate_staged: Arc::new(move |world, staged, target, value| {
                let handle = world
                    .entity_handle(&target.entity_id)?
                    .ok_or("Sequence target component is missing")?;
                let mut candidate = if let Some(existing) = staged.get::<T>(handle) {
                    existing.clone()
                } else {
                    world
                        .get_by_handle::<T>(handle)?
                        .ok_or("Sequence target component is missing")?
                        .clone()
                };
                staged_check_write(&mut candidate, target.parameter.as_deref(), value)?;
                staged_check_validate(&candidate)
            }),
            scene: Arc::new(move |scene, target, value| {
                ownership(scene, target)?;
                let source = scene
                    .entities
                    .get(&target.entity_id)
                    .ok_or("Sequence target entity is missing")?
                    .components
                    .get(&component)
                    .ok_or("Sequence target component is missing")?;
                let mut candidate: T =
                    serde::Deserialize::deserialize(source).map_err(|e| e.to_string())?;
                let current = read(&candidate, target.parameter.as_deref())?;
                if let Some(value) = value {
                    write(&mut candidate, target.parameter.as_deref(), value)?;
                }
                validate(&candidate)?;
                Ok(current)
            }),
            context_scene: Arc::new(move |context, target, value| {
                let scene = context.scene();
                ctx_ownership(scene, target)?;
                let mut candidate: T = if let Some(live) =
                    context.runtime_component::<T>(&target.entity_id, &ctx_component)
                {
                    live.clone()
                } else {
                    let source = scene
                        .entities
                        .get(&target.entity_id)
                        .ok_or("Sequence target entity is missing")?
                        .components
                        .get(&ctx_component)
                        .ok_or("Sequence target component is missing")?;
                    serde::Deserialize::deserialize(source).map_err(|e| e.to_string())?
                };
                let current = ctx_read(&candidate, target.parameter.as_deref())?;
                if let Some(value) = value {
                    ctx_write(&mut candidate, target.parameter.as_deref(), value)?;
                }
                ctx_validate(&candidate)?;
                Ok(current)
            }),
            parameters: Arc::new(|_| Vec::new()),
            has_custom_ownership: true,
        }
    }

    pub(super) fn with_builtin_ownership(mut self) -> Self {
        self.has_custom_ownership = false;
        self
    }

    /// Enumerate declared selectors for a parameterized adapter. Discovery never
    /// guesses keys by scanning unrelated component JSON.
    pub fn with_parameters(
        mut self,
        parameters: impl Fn(&Value) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        self.parameters = Arc::new(parameters);
        self
    }
}

#[derive(Clone, Default)]
pub struct SequenceTargetRegistry {
    adapters: BTreeMap<String, SequenceTargetAdapter>,
}

impl SequenceTargetRegistry {
    pub fn builtin() -> Self {
        builtin::registry()
    }
    pub fn register(&mut self, adapter: SequenceTargetAdapter) -> Result<(), String> {
        let descriptor = &adapter.descriptor;
        if !valid_name(&descriptor.property)
            || descriptor.component.is_empty()
            || descriptor.component.len() > 128
            || descriptor.description.len() > 2048
            || descriptor.value_types.is_empty()
            || descriptor.value_types.len() > 5
            || descriptor.write_paths.is_empty()
            || descriptor.write_paths.len() > 16
            || descriptor
                .write_paths
                .iter()
                .any(|path| !valid_pointer(path))
            || descriptor
                .bounds
                .is_some_and(|[min, max]| !min.is_finite() || !max.is_finite() || min > max)
        {
            return Err("Invalid sequence target descriptor".into());
        }
        if self.adapters.len() >= 128 || self.adapters.contains_key(&descriptor.property) {
            return Err("Sequence target properties must be unique; at most 128 adapters".into());
        }
        self.adapters.insert(descriptor.property.clone(), adapter);
        Ok(())
    }
    pub fn install(self, builder: &mut EngineBuilder) -> Result<(), String> {
        // A custom catalog starts from builtin(), retaining the engine's public
        // target vocabulary. Changing registered services after this is rejected.
        for descriptor in Self::builtin().descriptors() {
            if self
                .adapters
                .get(&descriptor.property)
                .is_none_or(|adapter| adapter.descriptor != descriptor)
            {
                return Err(
                    "Custom sequence registries must preserve all builtin target descriptors"
                        .into(),
                );
            }
        }
        builder.register_extension(
            SEQUENCE_TARGETS,
            json!({"targets":self.descriptors()}),
            self,
        )?;
        Ok(())
    }
    pub fn descriptors(&self) -> Vec<SequenceTargetDescriptor> {
        self.adapters
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect()
    }
    /// Resolve declared property aliases, including parent/child field writes.
    /// Trusted plugin callbacks must honor their declared complete write sets.
    pub fn conflicts(&self, a: &SequenceTarget, b: &SequenceTarget) -> Result<bool, String> {
        let a_adapter = self.adapter(a)?;
        let b_adapter = self.adapter(b)?;
        if a.entity_id != b.entity_id
            || a_adapter.descriptor.component != b_adapter.descriptor.component
        {
            return Ok(false);
        }
        let a_paths = resolved_write_paths(&a_adapter.descriptor, a);
        let b_paths = resolved_write_paths(&b_adapter.descriptor, b);
        Ok(a_paths
            .iter()
            .any(|a| b_paths.iter().any(|b| paths_overlap(a, b))))
    }
    fn adapter(&self, target: &SequenceTarget) -> Result<&SequenceTargetAdapter, String> {
        target.validate()?;
        let adapter = self
            .adapters
            .get(&target.property)
            .ok_or_else(|| format!("Unregistered sequence target property {}", target.property))?;
        if adapter.descriptor.parameter != target.parameter.is_some() {
            return Err(
                "Sequence target parameter presence does not match its registered contract".into(),
            );
        }
        Ok(adapter)
    }
    fn validate_value(
        adapter: &SequenceTargetAdapter,
        value: &SequenceValue,
    ) -> Result<(), String> {
        value.validate()?;
        if !adapter.descriptor.value_types.contains(&value.value_type()) {
            return Err("Sequence value type is not accepted by the registered target".into());
        }
        if let Some([min, max]) = adapter.descriptor.bounds
            && value.values().iter().any(|v| *v < min || *v > max)
        {
            return Err(format!("Sequence target value is outside {min}..{max}"));
        }
        Ok(())
    }
    /// Clamp overshoot to the property's declared interval before validating or
    /// publishing. Quaternion normalization stays in the interpolation path.
    pub fn clamp_eased(
        &self,
        target: &SequenceTarget,
        mut value: SequenceValue,
    ) -> Result<SequenceValue, String> {
        let adapter = self.adapter(target)?;
        let [min, max] = adapter.descriptor.bounds.unwrap_or([-100_000., 100_000.]);
        let values: &mut [f32] = match &mut value {
            SequenceValue::Scalar(v) => std::slice::from_mut(v),
            SequenceValue::Vec2(v) => v,
            SequenceValue::Vec3(v) => v,
            SequenceValue::Vec4(v) => v,
            SequenceValue::Quaternion(_) => {
                Self::validate_value(adapter, &value)?;
                return Ok(value);
            }
        };
        for v in values {
            *v = v.clamp(min.max(-100_000.), max.min(100_000.));
        }
        Self::validate_value(adapter, &value)?;
        Ok(value)
    }
    pub fn read(
        &self,
        world: &EngineWorld,
        target: &SequenceTarget,
    ) -> Result<SequenceValue, String> {
        let adapter = self.adapter(target)?;
        let value = (adapter.read)(world, target)?;
        Self::validate_value(adapter, &value)?;
        Ok(value)
    }
    pub fn write(
        &self,
        world: &mut EngineWorld,
        target: &SequenceTarget,
        value: &SequenceValue,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        Self::validate_value(adapter, value)?;
        if self.read(world, target)?.value_type() != value.value_type() {
            return Err("Sequence target cannot change its current value type".into());
        }
        (adapter.write)(world, target, value)
    }
    pub fn validate_scene_target(
        &self,
        scene: &Scene,
        target: &SequenceTarget,
        value: Option<&SequenceValue>,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        ownership::validate(scene, target, &adapter.descriptor)?;
        if let Some(value) = value {
            Self::validate_value(adapter, value)?;
        }
        let current = (adapter.scene)(scene, target, value)?;
        Self::validate_value(adapter, &current)?;
        if value.is_some_and(|value| value.value_type() != current.value_type()) {
            return Err("Sequence target cannot change its current value type".into());
        }
        Ok(())
    }
    pub(crate) fn validate_context_scene_target(
        &self,
        context: &ValidationContext<'_>,
        target: &SequenceTarget,
        value: Option<&SequenceValue>,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        ownership::validate(context.scene(), target, &adapter.descriptor)?;
        if let Some(value) = value {
            Self::validate_value(adapter, value)?;
        }
        let current = (adapter.context_scene)(context, target, value)?;
        Self::validate_value(adapter, &current)?;
        if value.is_some_and(|value| value.value_type() != current.value_type()) {
            return Err("Sequence target cannot change its current value type".into());
        }
        Ok(())
    }
    /// Validate a sampled or captured value without serializing the scene or
    /// publishing the candidate. The enclosing scene admission still owns
    /// cross-system authority checks.
    pub fn validate_world_value(
        &self,
        world: &EngineWorld,
        target: &SequenceTarget,
        value: &SequenceValue,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        Self::validate_value(adapter, value)?;
        if self.read(world, target)?.value_type() != value.value_type() {
            return Err("Sequence target cannot change its current value type".into());
        }
        (adapter.validate_world)(world, target, value)
    }

    /// Live-world equivalent of [`validate_scene_target`] that avoids serializing
    /// the entire scene for built-in adapters while preserving custom ownership
    /// callbacks via a lazily materialized scene cache.
    pub(crate) fn validate_world_target(
        &self,
        world: &EngineWorld,
        target: &SequenceTarget,
        value: Option<&SequenceValue>,
        fallback_scene: &mut Option<Scene>,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        if adapter.has_custom_ownership {
            let scene = match fallback_scene {
                Some(scene) => scene,
                None => fallback_scene.insert(world.scene()?),
            };
            return self.validate_scene_target(scene, target, value);
        }
        ownership::validate_world(world, target, &adapter.descriptor)?;
        if let Some(value) = value {
            Self::validate_value(adapter, value)?;
        }
        let current = (adapter.read)(world, target)?;
        Self::validate_value(adapter, &current)?;
        if let Some(value) = value {
            if value.value_type() != current.value_type() {
                return Err("Sequence target cannot change its current value type".into());
            }
            (adapter.validate_world)(world, target, value)?;
        } else {
            (adapter.validate_world)(world, target, &current)?;
        }
        Ok(())
    }
    pub(crate) fn all_builtin_ownership(&self) -> bool {
        self.adapters
            .values()
            .all(|entry| !entry.has_custom_ownership)
    }

    pub(crate) fn extra_physical_components() -> &'static [&'static str] {
        ownership::EXTRA_PHYSICAL_COMPONENTS
    }

    pub(crate) fn read_staged(
        &self,
        world: &engine_core::ReadWorld<'_>,
        staged: &StagedTargetWrites,
        target: &SequenceTarget,
    ) -> Result<SequenceValue, String> {
        let adapter = self.adapter(target)?;
        let value = (adapter.read_staged)(world, staged, target)?;
        Self::validate_value(adapter, &value)?;
        Ok(value)
    }

    pub(crate) fn write_staged(
        &self,
        world: &engine_core::ReadWorld<'_>,
        staged: &mut StagedTargetWrites,
        target: &SequenceTarget,
        value: &SequenceValue,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        Self::validate_value(adapter, value)?;
        if self.read_staged(world, staged, target)?.value_type() != value.value_type() {
            return Err("Sequence target cannot change its current value type".into());
        }
        (adapter.write_staged)(world, staged, target, value)
    }

    pub(crate) fn validate_world_target_read(
        &self,
        world: &engine_core::ReadWorld<'_>,
        staged: &StagedTargetWrites,
        target: &SequenceTarget,
        value: Option<&SequenceValue>,
    ) -> Result<(), String> {
        let adapter = self.adapter(target)?;
        if adapter.has_custom_ownership {
            return Err("Custom ownership adapters require serial execution".into());
        }
        ownership::validate_world_read(world, target, &adapter.descriptor)?;
        if let Some(value) = value {
            Self::validate_value(adapter, value)?;
        }
        let current = (adapter.read_staged)(world, staged, target)?;
        Self::validate_value(adapter, &current)?;
        if let Some(value) = value {
            if value.value_type() != current.value_type() {
                return Err("Sequence target cannot change its current value type".into());
            }
            (adapter.validate_staged)(world, staged, target, value)?;
        } else {
            (adapter.validate_staged)(world, staged, target, &current)?;
        }
        Ok(())
    }

    pub fn inspect_entity(&self, scene: &Scene, entity_id: &str) -> Vec<SequenceTargetInspection> {
        self.inspect_entity_limited(scene, entity_id, None, usize::MAX)
            .0
    }
    /// Return a bounded window and the full discovered count. Target validation
    /// and ownership matching run only for returned entries, not truncated rows.
    pub fn inspect_entity_limited(
        &self,
        scene: &Scene,
        entity_id: &str,
        property: Option<&str>,
        limit: usize,
    ) -> (Vec<SequenceTargetInspection>, usize) {
        let Some(entity) = scene.entities.get(entity_id) else {
            return (Vec::new(), 0);
        };
        let mut result = Vec::new();
        let mut total = 0;
        let owners: Vec<_> = scene
            .entities
            .iter()
            .flat_map(|(id, entity)| {
                entity
                    .components
                    .get("engine.sequence@1")
                    .and_then(|source| source["tracks"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(move |track| {
                        serde_json::from_value::<SequenceTarget>(track["target"].clone())
                            .ok()
                            .filter(|target| target.entity_id == entity_id)
                            .map(|target| (id, target))
                    })
            })
            .collect();
        for adapter in self.adapters.values() {
            let descriptor = &adapter.descriptor;
            if property.is_some_and(|property| property != descriptor.property) {
                continue;
            }
            let Some(source) = entity.components.get(&descriptor.component) else {
                continue;
            };
            let parameters: Vec<_> = if descriptor.parameter {
                (adapter.parameters)(source)
                    .into_iter()
                    .take(128)
                    .map(Some)
                    .collect()
            } else {
                vec![None]
            };
            for parameter in parameters {
                total += 1;
                if result.len() >= limit {
                    continue;
                }
                let target = SequenceTarget {
                    entity_id: entity_id.into(),
                    property: descriptor.property.clone(),
                    parameter,
                };
                let current = (adapter.scene)(scene, &target, None).ok();
                let error = self.validate_scene_target(scene, &target, None).err();
                result.push(SequenceTargetInspection {
                    value_type: current.as_ref().map(SequenceValue::value_type),
                    current,
                    available: error.is_none(),
                    reason: error,
                    sequence_owners: owners
                        .iter()
                        .filter(|(_, other)| self.conflicts(other, &target).unwrap_or(false))
                        .map(|(id, _)| (*id).clone())
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    target,
                });
            }
        }
        (result, total)
    }
}

pub fn register_sequence_targets(builder: &mut EngineBuilder) -> Result<(), String> {
    if builder.extension::<SequenceTargetRegistry>().is_none() {
        SequenceTargetRegistry::builtin().install(builder)?;
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}

fn valid_pointer(pointer: &str) -> bool {
    if !pointer.starts_with('/') || pointer.len() > 256 || pointer.chars().any(char::is_control) {
        return false;
    }
    let mut bytes = pointer.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return false;
        }
    }
    true
}

fn resolved_write_paths(
    descriptor: &SequenceTargetDescriptor,
    target: &SequenceTarget,
) -> Vec<String> {
    descriptor
        .write_paths
        .iter()
        .map(|path| {
            target.parameter.as_ref().map_or_else(
                || path.clone(),
                |parameter| format!("{path}/{}", parameter.replace('~', "~0").replace('/', "~1")),
            )
        })
        .collect()
}

fn paths_overlap(a: &str, b: &str) -> bool {
    a == b
        || a.strip_prefix(b)
            .is_some_and(|suffix| suffix.starts_with('/'))
        || b.strip_prefix(a)
            .is_some_and(|suffix| suffix.starts_with('/'))
}
