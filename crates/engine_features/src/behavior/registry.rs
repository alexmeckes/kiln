use super::*;
use engine_core::{EngineWorld, TickContext};
use engine_model::{Diagnostic, Scene, ValidationContext};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::borrow::Cow;
use std::sync::Arc;

pub(crate) enum BehaviorSceneView<'a, 'scene> {
    Scene(&'a Scene),
    Context(&'a ValidationContext<'scene>),
}

impl<'a, 'scene> BehaviorSceneView<'a, 'scene> {
    #[inline]
    pub(crate) fn scene(&self) -> &Scene {
        match self {
            Self::Scene(scene) => scene,
            Self::Context(ctx) => ctx.scene(),
        }
    }

    pub(crate) fn component<T: engine_core::Component + Clone + DeserializeOwned>(
        &self,
        id: &str,
        key: &str,
    ) -> Result<Cow<'_, T>, String> {
        if let Self::Context(ctx) = self
            && let Some(live) = ctx.runtime_component::<T>(id, key)
        {
            return Ok(Cow::Borrowed(live));
        }
        let value = self
            .scene()
            .entities
            .get(id)
            .and_then(|entity| entity.components.get(key))
            .ok_or("Behavior target component missing")?;
        let decoded: T = serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
        Ok(Cow::Owned(decoded))
    }
}

/// A capability is executable trusted Rust with a versioned, discoverable
/// contract. Parameters are scalars; entity arguments resolve explicit named bindings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorCapabilityDescriptor {
    pub name: String,
    pub version: u32,
    pub description: String,
    pub arguments: BTreeMap<String, BehaviorValueType>,
    pub required_component: Option<String>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
}

type Validate = Arc<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;
type ValidateScene =
    Arc<dyn Fn(&BehaviorSceneView<'_, '_>, &str, &Value) -> Result<(), String> + Send + Sync>;
type Execute =
    Arc<dyn Fn(&mut EngineWorld, &str, &Value, &TickContext) -> Result<(), String> + Send + Sync>;
type Evaluate =
    Arc<dyn Fn(&EngineWorld, &str, &Value, &TickContext) -> Result<bool, String> + Send + Sync>;
#[derive(Clone)]
struct Command {
    descriptor: BehaviorCapabilityDescriptor,
    validate: Validate,
    scene: ValidateScene,
    execute: Execute,
}
#[derive(Clone)]
struct Condition {
    descriptor: BehaviorCapabilityDescriptor,
    validate: Validate,
    scene: ValidateScene,
    evaluate: Evaluate,
}
#[derive(Clone, Default)]
pub struct BehaviorRegistry {
    commands: BTreeMap<String, Command>,
    conditions: BTreeMap<String, Condition>,
    has_custom_capabilities: bool,
}

impl BehaviorRegistry {
    pub fn builtin() -> Self {
        let mut reg = builtin::registry();
        reg.has_custom_capabilities = false;
        reg
    }

    #[inline]
    pub(crate) fn has_custom_capabilities(&self) -> bool {
        self.has_custom_capabilities
    }

    pub(crate) fn register_builtin_command_with_view<P: DeserializeOwned + 'static>(
        &mut self,
        descriptor: BehaviorCapabilityDescriptor,
        validate: impl Fn(&P) -> Result<(), String> + Send + Sync + 'static,
        scene: impl Fn(&BehaviorSceneView<'_, '_>, &str, &P) -> Result<(), String>
        + Send
        + Sync
        + 'static,
        execute: impl Fn(&mut EngineWorld, &str, &P, &TickContext) -> Result<(), String>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        self.validate_descriptor(&descriptor)?;
        let name = descriptor.name.clone();
        self.commands.insert(
            name,
            Command {
                descriptor,
                validate: Arc::new(move |args| validate(&decode::<P>(args)?)),
                scene: Arc::new(move |source, target, args| {
                    scene(source, target, &decode::<P>(args)?)
                }),
                execute: Arc::new(move |world, target, args, context| {
                    execute(world, target, &decode::<P>(args)?, context)
                }),
            },
        );
        Ok(())
    }

    pub(crate) fn register_builtin_condition_with_view<P: DeserializeOwned + 'static>(
        &mut self,
        descriptor: BehaviorCapabilityDescriptor,
        validate: impl Fn(&P) -> Result<(), String> + Send + Sync + 'static,
        scene: impl Fn(&BehaviorSceneView<'_, '_>, &str, &P) -> Result<(), String>
        + Send
        + Sync
        + 'static,
        evaluate: impl Fn(&EngineWorld, &str, &P, &TickContext) -> Result<bool, String>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        self.validate_descriptor(&descriptor)?;
        if !descriptor.writes.is_empty() {
            return Err("Behavior conditions cannot declare writes".into());
        }
        let name = descriptor.name.clone();
        self.conditions.insert(
            name,
            Condition {
                descriptor,
                validate: Arc::new(move |args| validate(&decode::<P>(args)?)),
                scene: Arc::new(move |source, target, args| {
                    scene(source, target, &decode::<P>(args)?)
                }),
                evaluate: Arc::new(move |world, target, args, context| {
                    evaluate(world, target, &decode::<P>(args)?, context)
                }),
            },
        );
        Ok(())
    }

    pub fn register_command<P: DeserializeOwned + 'static>(
        &mut self,
        descriptor: BehaviorCapabilityDescriptor,
        validate: impl Fn(&P) -> Result<(), String> + Send + Sync + 'static,
        scene: impl Fn(&Scene, &str, &P) -> Result<(), String> + Send + Sync + 'static,
        execute: impl Fn(&mut EngineWorld, &str, &P, &TickContext) -> Result<(), String>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        self.has_custom_capabilities = true;
        self.register_builtin_command_with_view(
            descriptor,
            validate,
            move |view, target, args| scene(view.scene(), target, args),
            execute,
        )
    }
    pub fn register_condition<P: DeserializeOwned + 'static>(
        &mut self,
        descriptor: BehaviorCapabilityDescriptor,
        validate: impl Fn(&P) -> Result<(), String> + Send + Sync + 'static,
        scene: impl Fn(&Scene, &str, &P) -> Result<(), String> + Send + Sync + 'static,
        evaluate: impl Fn(&EngineWorld, &str, &P, &TickContext) -> Result<bool, String>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        self.has_custom_capabilities = true;
        self.register_builtin_condition_with_view(
            descriptor,
            validate,
            move |view, target, args| scene(view.scene(), target, args),
            evaluate,
        )
    }
    fn validate_descriptor(&self, descriptor: &BehaviorCapabilityDescriptor) -> Result<(), String> {
        if self.commands.len() + self.conditions.len() >= 128
            || self.commands.contains_key(&descriptor.name)
            || self.conditions.contains_key(&descriptor.name)
            || !validation::name(&descriptor.name)
            || descriptor.version == 0
            || descriptor.description.len() > 2048
            || descriptor.arguments.len() > 16
            || descriptor
                .arguments
                .keys()
                .any(|key| !validation::name(key))
            || descriptor.reads.len() > 32
            || descriptor.writes.len() > 32
            || descriptor
                .reads
                .iter()
                .chain(&descriptor.writes)
                .any(|key| !validation::name(key))
            || descriptor
                .required_component
                .as_ref()
                .is_some_and(|key| !validation::name(key))
        {
            return Err("Invalid or duplicate behavior capability descriptor (maximum 128)".into());
        }
        Ok(())
    }
    pub fn install(self, builder: &mut EngineBuilder) -> Result<(), String> {
        for expected in Self::builtin().command_descriptors() {
            if self
                .commands
                .get(&expected.name)
                .is_none_or(|value| value.descriptor != expected)
            {
                return Err(
                    "Custom behavior registries must retain builtin command descriptors".into(),
                );
            }
        }
        for expected in Self::builtin().condition_descriptors() {
            if self
                .conditions
                .get(&expected.name)
                .is_none_or(|value| value.descriptor != expected)
            {
                return Err(
                    "Custom behavior registries must retain builtin condition descriptors".into(),
                );
            }
        }
        builder.register_extension(BEHAVIOR_REGISTRY, self.descriptors(), self)?;
        Ok(())
    }
    pub fn command_descriptors(&self) -> Vec<BehaviorCapabilityDescriptor> {
        self.commands
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect()
    }
    pub fn condition_descriptors(&self) -> Vec<BehaviorCapabilityDescriptor> {
        self.conditions
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect()
    }
    pub fn descriptors(&self) -> Value {
        json!({"commands":self.command_descriptors(),"conditions":self.condition_descriptors()})
    }
    pub fn validate_scene(&self, scene: &Scene) -> Vec<Diagnostic> {
        self.validate_scene_view(&BehaviorSceneView::Scene(scene))
    }

    pub(crate) fn validate_context_scene(
        &self,
        context: &ValidationContext<'_>,
    ) -> Vec<Diagnostic> {
        self.validate_scene_view(&BehaviorSceneView::Context(context))
    }

    fn validate_scene_view(&self, view: &BehaviorSceneView<'_, '_>) -> Vec<Diagnostic> {
        let scene = view.scene();
        let mut errors = Vec::new();
        let mut count = 0;
        for (id, entity) in &scene.entities {
            if !entity.components.contains_key(BEHAVIOR) {
                continue;
            }
            count += 1;
            let Ok(source) = view.component::<Behavior>(id, BEHAVIOR) else {
                continue;
            };
            if let Err(error) = self.validate_source_view(view, id, &source, &source.parameters) {
                errors.push(Diagnostic::new(
                    "behavior_contract",
                    format!("/entities/{id}/components/{BEHAVIOR}"),
                    error,
                ));
            }
        }
        if count > MAX_BEHAVIORS {
            errors.push(Diagnostic::new(
                "behavior_capacity",
                "/entities",
                "At most 128 behavior owners",
            ));
        }
        errors
    }

    pub fn validate_source(
        &self,
        scene: &Scene,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
    ) -> Result<(), String> {
        self.validate_source_view(&BehaviorSceneView::Scene(scene), owner, source, parameters)
    }

    pub(crate) fn validate_source_view(
        &self,
        view: &BehaviorSceneView<'_, '_>,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
    ) -> Result<(), String> {
        let scene = view.scene();
        validate_behavior(source)?;
        for binding in &source.bindings {
            if !scene.entities.contains_key(&binding.entity_id) {
                return Err(format!("Missing behavior binding entity {}", binding.name));
            }
        }
        for node in &source.states {
            for call in node.enter.iter().chain(&node.exit) {
                self.validate_call_view(view, owner, source, parameters, call, false)?;
            }
            for transition in &node.transitions {
                validation::validate_trigger(source, parameters, &transition.trigger)?;
                if let BehaviorTrigger::SequenceMarker {
                    source: binding, ..
                } = &transition.trigger
                {
                    let target = resolve_target(owner, source, Some(binding))?;
                    if !scene.entities[&target]
                        .components
                        .contains_key(crate::SEQUENCE)
                    {
                        return Err("Sequence-marker binding requires a sequence".into());
                    }
                }
                for call in &transition.conditions {
                    self.validate_call_view(view, owner, source, parameters, call, true)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_call(
        &self,
        scene: &Scene,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
        call: &BehaviorCall,
        condition: bool,
    ) -> Result<(), String> {
        self.validate_call_view(
            &BehaviorSceneView::Scene(scene),
            owner,
            source,
            parameters,
            call,
            condition,
        )
    }

    pub(super) fn validate_call_view(
        &self,
        view: &BehaviorSceneView<'_, '_>,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
        call: &BehaviorCall,
        condition: bool,
    ) -> Result<(), String> {
        let scene = view.scene();
        let (descriptor, validate, scene_validate) = if condition {
            let entry = self
                .conditions
                .get(&call.capability)
                .ok_or_else(|| format!("Unknown behavior condition {}", call.capability))?;
            (&entry.descriptor, &entry.validate, &entry.scene)
        } else {
            let entry = self
                .commands
                .get(&call.capability)
                .ok_or_else(|| format!("Unknown behavior command {}", call.capability))?;
            (&entry.descriptor, &entry.validate, &entry.scene)
        };
        let target = resolve_target(owner, source, call.target.as_deref())?;
        if !scene.entities.contains_key(&target) {
            return Err("Missing behavior target".into());
        }
        if descriptor
            .required_component
            .as_ref()
            .is_some_and(|component| !scene.entities[&target].components.contains_key(component))
        {
            return Err(format!(
                "{} requires {:?} on target",
                call.capability, descriptor.required_component
            ));
        }
        let arguments = arguments(call, source, parameters, descriptor)?;
        validate(&arguments)?;
        scene_validate(view, &target, &arguments)
    }
    pub(super) fn execute_bound(
        &self,
        world: &mut EngineWorld,
        owner: &str,
        call: &BoundBehaviorCall,
        context: &TickContext,
    ) -> Result<(), String> {
        let source = call.source()?;
        let command = self
            .commands
            .get(&call.call.capability)
            .ok_or("Unknown behavior command")?;
        let target = resolve_target(owner, &source, call.call.target.as_deref())?;
        let args = arguments(&call.call, &source, &source.parameters, &command.descriptor)?;
        (command.validate)(&args)?;
        (command.execute)(world, &target, &args, context)
    }
    pub(super) fn evaluate_bound(
        &self,
        world: &EngineWorld,
        owner: &str,
        call: &BoundBehaviorCall,
        context: &TickContext,
    ) -> Result<bool, String> {
        let source = call.source()?;
        let condition = self
            .conditions
            .get(&call.call.capability)
            .ok_or("Unknown behavior condition")?;
        let target = resolve_target(owner, &source, call.call.target.as_deref())?;
        let args = arguments(
            &call.call,
            &source,
            &source.parameters,
            &condition.descriptor,
        )?;
        (condition.validate)(&args)?;
        (condition.evaluate)(world, &target, &args, context)
    }
    pub(super) fn resolve_command_args(
        &self,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
        call: &BehaviorCall,
    ) -> Result<(String, Value), String> {
        let command = self
            .commands
            .get(&call.capability)
            .ok_or("Unknown behavior command")?;
        let target = resolve_target(owner, source, call.target.as_deref())?;
        let args = arguments(call, source, parameters, &command.descriptor)?;
        (command.validate)(&args)?;
        Ok((target, args))
    }
    pub(super) fn resolve_condition_args(
        &self,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
        call: &BehaviorCall,
    ) -> Result<(&BehaviorCapabilityDescriptor, String, Value), String> {
        let condition = self
            .conditions
            .get(&call.capability)
            .ok_or("Unknown behavior condition")?;
        let target = resolve_target(owner, source, call.target.as_deref())?;
        let args = arguments(call, source, parameters, &condition.descriptor)?;
        (condition.validate)(&args)?;
        Ok((&condition.descriptor, target, args))
    }
    pub(super) fn prepare_command(
        &self,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
        call: &BehaviorCall,
    ) -> Result<(Execute, String, Value), String> {
        let command = self
            .commands
            .get(&call.capability)
            .ok_or("Unknown behavior command")?;
        let target = resolve_target(owner, source, call.target.as_deref())?;
        let args = arguments(call, source, parameters, &command.descriptor)?;
        (command.validate)(&args)?;
        Ok((Arc::clone(&command.execute), target, args))
    }
    pub(super) fn evaluate_params(
        &self,
        world: &EngineWorld,
        owner: &str,
        source: &Behavior,
        parameters: &BTreeMap<String, BehaviorValue>,
        call: &BehaviorCall,
        context: &TickContext,
    ) -> Result<bool, String> {
        let condition = self
            .conditions
            .get(&call.capability)
            .ok_or("Unknown behavior condition")?;
        let target = resolve_target(owner, source, call.target.as_deref())?;
        let args = arguments(call, source, parameters, &condition.descriptor)?;
        (condition.validate)(&args)?;
        (condition.evaluate)(world, &target, &args, context)
    }
    pub(super) fn evaluate(
        &self,
        world: &EngineWorld,
        owner: &str,
        source: &Behavior,
        state: &BehaviorState,
        call: &BehaviorCall,
        context: &TickContext,
    ) -> Result<bool, String> {
        self.evaluate_params(world, owner, source, &state.parameters, call, context)
    }
}
fn decode<P: DeserializeOwned>(args: &Value) -> Result<P, String> {
    serde::Deserialize::deserialize(args)
        .map_err(|error| format!("Behavior argument decoding: {error}"))
}
fn arguments(
    call: &BehaviorCall,
    source: &Behavior,
    parameters: &BTreeMap<String, BehaviorValue>,
    descriptor: &BehaviorCapabilityDescriptor,
) -> Result<Value, String> {
    if call.arguments.len() != descriptor.arguments.len() {
        return Err(format!(
            "{} requires exactly its declared arguments",
            call.capability
        ));
    }
    let mut result = serde_json::Map::new();
    for (name, expected) in &descriptor.arguments {
        let argument = call
            .arguments
            .get(name)
            .ok_or_else(|| format!("Missing behavior argument {name}"))?;
        // UUIDs are never smuggled through scalar parameters: this indirection
        // keeps every entity reference visible to prefab and world remapping.
        let value = if *expected == BehaviorValueType::Entity {
            let BehaviorArgument::Binding { name: binding } = argument else {
                return Err(format!(
                    "Behavior argument {name} requires an entity binding"
                ));
            };
            Value::String(resolve_target("owner", source, Some(binding))?)
        } else {
            let value = argument.resolve(parameters)?;
            value.validate()?;
            if &value.value_type() != expected {
                return Err(format!("Behavior argument {name} requires {expected:?}"));
            }
            value.plain()
        };
        result.insert(name.clone(), value);
    }
    Ok(result.into())
}
pub(super) fn resolve_target(
    owner: &str,
    source: &Behavior,
    binding: Option<&str>,
) -> Result<String, String> {
    match binding {
        None => Ok(owner.into()),
        Some(name) => source
            .bindings
            .iter()
            .find(|binding| binding.name == name)
            .map(|binding| binding.entity_id.clone())
            .ok_or_else(|| format!("Unknown behavior binding {name}")),
    }
}
