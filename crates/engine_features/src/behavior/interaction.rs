//! Shared, bounded observations for optional physics behavior adapters.
//!
//! The owning solver supplies authoritative pair membership. This module stores
//! only pairs explicitly referenced by behavior conditions, never diagnostic events.
use super::{
    BEHAVIOR, Behavior, BehaviorArgument, BehaviorCapabilityDescriptor, BehaviorRegistry,
    BehaviorValueType,
};
use engine_core::{EngineWorld, MAX_TICK, TickContext};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INTERACTION_PAIRS: usize = 256;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    Contact,
    Sensor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionPhase {
    Touching,
    Entered,
    Exited,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct InteractionPair {
    pub kind: InteractionKind,
    pub first: String,
    pub second: String,
}
impl InteractionPair {
    pub fn new(kind: InteractionKind, first: &str, second: &str) -> Result<Self, String> {
        if first == second {
            return Err("Interaction conditions require two distinct bodies".into());
        }
        for id in [first, second] {
            uuid::Uuid::parse_str(id).map_err(|_| "Interaction body must be a UUID")?;
        }
        let (first, second) = if first < second {
            (first, second)
        } else {
            (second, first)
        };
        Ok(Self {
            kind,
            first: first.into(),
            second: second.into(),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InteractionObservation {
    pub pair: InteractionPair,
    pub previous: bool,
    pub touching: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InteractionFrame {
    /// Continuous world clock at fresh startup, which may follow scene travel.
    pub initialized_tick: u64,
    /// Last completed solver tick. None before the first physics step.
    pub tick: Option<u64>,
    pub observations: Vec<InteractionObservation>,
}
impl InteractionFrame {
    pub fn validate(&self) -> Result<(), String> {
        if self.observations.len() > MAX_INTERACTION_PAIRS
            || self.initialized_tick > MAX_TICK
            || self
                .tick
                .is_some_and(|tick| tick >= MAX_TICK || tick < self.initialized_tick)
        {
            return Err("Interaction frame exceeds pair or clock bounds".into());
        }
        let mut previous = None;
        for observation in &self.observations {
            let pair = &observation.pair;
            if pair.first >= pair.second
                || InteractionPair::new(pair.kind, &pair.first, &pair.second)? != *pair
                || previous.is_some_and(|previous| previous >= pair)
                || (self.tick.is_none() && observation.previous != observation.touching)
            {
                return Err(
                    "Interaction frame has invalid ordering, identities or initial edges".into(),
                );
            }
            previous = Some(pair);
        }
        Ok(())
    }

    /// Checkpoint/source validation also runs after each complete simulation tick.
    pub fn validate_completed(
        &self,
        pairs: &[InteractionPair],
        world_tick: u64,
        touching: impl Fn(&InteractionPair) -> bool,
    ) -> Result<(), String> {
        self.validate()?;
        let clock_matches = match self.tick {
            Some(tick) => Some(tick) == world_tick.checked_sub(1),
            None => world_tick == self.initialized_tick,
        };
        if !clock_matches
            || !self
                .observations
                .iter()
                .map(|item| &item.pair)
                .eq(pairs.iter())
            || self
                .observations
                .iter()
                .any(|item| item.touching != touching(&item.pair))
        {
            return Err("Interaction frame disagrees with source subscriptions, completed clock or solver pairs".into());
        }
        Ok(())
    }

    /// Zero-delta admission preserves retained deliveries. New or changed
    /// membership establishes a baseline without synthesizing enter/exit edges.
    pub fn reconcile(
        &self,
        pairs: Vec<InteractionPair>,
        touching: impl Fn(&InteractionPair) -> bool,
    ) -> Self {
        Self {
            initialized_tick: self.initialized_tick,
            tick: self.tick,
            observations: pairs
                .into_iter()
                .map(|pair| {
                    let current = touching(&pair);
                    let prior = self
                        .observations
                        .binary_search_by(|item| item.pair.cmp(&pair))
                        .ok()
                        .map(|index| &self.observations[index]);
                    let previous = prior
                        .filter(|item| item.touching == current)
                        .map_or(current, |item| item.previous);
                    InteractionObservation {
                        pair,
                        previous,
                        touching: current,
                    }
                })
                .collect(),
        }
    }

    pub fn sample(
        &self,
        pairs: Vec<InteractionPair>,
        tick: u64,
        touching: impl Fn(&InteractionPair) -> bool,
    ) -> Self {
        Self {
            initialized_tick: self.initialized_tick,
            tick: Some(tick),
            observations: pairs
                .into_iter()
                .map(|pair| {
                    let current = touching(&pair);
                    let previous = self
                        .observations
                        .binary_search_by(|item| item.pair.cmp(&pair))
                        .ok()
                        .is_some_and(|index| self.observations[index].touching);
                    InteractionObservation {
                        pair,
                        previous,
                        touching: current,
                    }
                })
                .collect(),
        }
    }

    pub fn matches(
        &self,
        pair: &InteractionPair,
        phase: InteractionPhase,
        tick: u64,
    ) -> Result<bool, String> {
        let index = self
            .observations
            .binary_search_by(|item| item.pair.cmp(pair))
            .map_err(|_| "Interaction pair was not admitted by its observation plugin")?;
        if tick.checked_sub(1) != self.tick || self.tick.is_none() {
            return Ok(false);
        }
        let observation = &self.observations[index];
        Ok(match phase {
            InteractionPhase::Touching => observation.touching,
            InteractionPhase::Entered => observation.touching && !observation.previous,
            InteractionPhase::Exited => !observation.touching && observation.previous,
        })
    }
}

fn capability(name: &str, namespace: &str) -> Option<(InteractionKind, InteractionPhase)> {
    let suffix = name.strip_prefix(namespace)?.strip_prefix('.')?;
    let (kind, phase) = suffix.split_once('_')?;
    let kind = match kind {
        "contact" => InteractionKind::Contact,
        "sensor" => InteractionKind::Sensor,
        _ => return None,
    };
    let phase = match phase {
        "touching" => InteractionPhase::Touching,
        "entered" => InteractionPhase::Entered,
        "exited" => InteractionPhase::Exited,
        _ => return None,
    };
    Some((kind, phase))
}

fn collect_pairs<'a>(
    sources: impl IntoIterator<Item = (&'a str, &'a Behavior)>,
    namespace: &str,
) -> Result<Vec<InteractionPair>, String> {
    let mut pairs = BTreeSet::new();
    for (owner, source) in sources {
        let binding = |name: &str| {
            source
                .bindings
                .iter()
                .find(|binding| binding.name == name)
                .map(|binding| binding.entity_id.as_str())
                .ok_or_else(|| format!("Unknown interaction binding {name}"))
        };
        for call in source
            .states
            .iter()
            .flat_map(|state| &state.transitions)
            .flat_map(|transition| &transition.conditions)
        {
            let Some((kind, _)) = capability(&call.capability, namespace) else {
                continue;
            };
            let target = call
                .target
                .as_deref()
                .map(binding)
                .transpose()?
                .unwrap_or(owner);
            let Some(BehaviorArgument::Binding { name }) = call.arguments.get("other") else {
                return Err("Interaction `other` must use an entity binding".into());
            };
            pairs.insert(InteractionPair::new(kind, target, binding(name)?)?);
            if pairs.len() > MAX_INTERACTION_PAIRS {
                return Err(format!(
                    "At most {MAX_INTERACTION_PAIRS} unique {namespace} interaction pairs may be observed"
                ));
            }
        }
    }
    Ok(pairs.into_iter().collect())
}

pub fn scene_interaction_pairs(
    scene: &Scene,
    namespace: &str,
) -> Result<Vec<InteractionPair>, String> {
    let sources = scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            entity.components.get(BEHAVIOR).map(|value| {
                <Behavior as serde::Deserialize>::deserialize(value)
                    .map(|source| (id.as_str(), source))
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    collect_pairs(sources.iter().map(|(id, source)| (*id, source)), namespace)
}

pub fn world_interaction_pairs(
    world: &EngineWorld,
    namespace: &str,
) -> Result<Vec<InteractionPair>, String> {
    let ids = world.query::<Behavior>();
    collect_pairs(
        ids.iter().filter_map(|id| {
            world
                .get::<Behavior>(id)
                .map(|source| (id.as_str(), source))
        }),
        namespace,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairArgument {
    other: String,
}

/// Register the same lossless pair contract for either solver, with its own
/// schema names and authoritative observation resource supplied by the plugin.
pub fn register_interaction_conditions(
    registry: &mut BehaviorRegistry,
    namespace: &'static str,
    resource: &'static str,
    body: &'static str,
    collider: &'static str,
    observe: impl Fn(
        &EngineWorld,
        &InteractionPair,
        InteractionPhase,
        &TickContext,
    ) -> Result<bool, String>
    + Send
    + Sync
    + Copy
    + 'static,
) -> Result<(), String> {
    for kind in ["contact", "sensor"] {
        for phase in ["touching", "entered", "exited"] {
            let name = format!("{namespace}.{kind}_{phase}");
            let (kind, phase) = capability(&name, namespace).unwrap();
            registry.register_condition(
                BehaviorCapabilityDescriptor {
                    name,
                    version: 1,
                    description: format!("Observe {kind:?} {phase:?} from the prior completed physics tick; requires the {namespace} behavior observation plugin, with at most {MAX_INTERACTION_PAIRS} unique subscribed pairs."),
                    arguments: BTreeMap::from([("other".into(), BehaviorValueType::Entity)]),
                    required_component: Some(collider.into()),
                    reads: vec![resource.into()],
                    writes: vec![],
                },
                |_: &PairArgument| Ok(()),
                move |scene, target, arguments| {
                    InteractionPair::new(kind, target, &arguments.other)?;
                    let mut sensor = false;
                    for id in [target, &arguments.other] {
                        let entity = scene.entities.get(id).ok_or("Interaction body does not exist")?;
                        if !entity.components.contains_key(body) || !entity.components.contains_key(collider) {
                            return Err(format!("Interaction {id} requires {body} and {collider}"));
                        }
                        sensor |= entity.components[collider].get("sensor").and_then(serde_json::Value::as_bool).unwrap_or(false);
                    }
                    if sensor != (kind == InteractionKind::Sensor) {
                        return Err("Sensor conditions require at least one sensor; contact conditions require two solid colliders".into());
                    }
                    Ok(())
                },
                move |world, target, arguments, context| observe(world, &InteractionPair::new(kind, target, &arguments.other)?, phase, context),
            )?;
        }
    }
    Ok(())
}

/// Dimension-tagged interaction frame resource shared by 2D (`D=2`) and 3D (`D=3`) adapters.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DimensionInteractionFrame<const D: u8> {
    pub frame: InteractionFrame,
}

#[doc(hidden)]
pub fn register_interaction_types<const D: u8>(
    builder: &mut engine_core::EngineBuilder,
    frame_resource: &'static str,
    namespace: &'static str,
) -> Result<(), String> {
    builder.register_resource(
        frame_resource,
        DimensionInteractionFrame::<D>::default(),
        |value| value.frame.validate(),
    )?;
    builder.register_resource_clock_fields::<DimensionInteractionFrame<D>>(
        frame_resource,
        engine_core::ClockFields::new(&["/frame/initialized_tick", "/frame/tick"]),
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator(frame_resource, move |scene| {
            match scene_interaction_pairs(scene, namespace) {
                Ok(_) => vec![],
                Err(error) => vec![engine_model::Diagnostic::new(
                    "interaction_subscriptions",
                    "/entities",
                    error,
                )],
            }
        })?;
    Ok(())
}

/// Plugin registration specification for [`register_interaction_plugin`].
#[doc(hidden)]
pub struct InteractionPluginSpec {
    pub physics_state_resource: &'static str,
    pub frame_resource: &'static str,
    pub namespace: &'static str,
    pub missing_error: &'static str,
    pub init_sys: &'static str,
    pub after_init: &'static str,
    pub reconcile_sys: &'static str,
    pub after_reconcile: &'static str,
    pub observe_sys: &'static str,
    pub after_step: &'static str,
    pub initialize: engine_core::SystemFn,
    pub reconcile: engine_core::SystemFn,
    pub sample: engine_core::SystemFn,
    pub validate_restored: engine_core::WorldValidator,
}

#[doc(hidden)]
pub fn register_interaction_plugin<const D: u8>(
    builder: &mut engine_core::EngineBuilder,
    spec: InteractionPluginSpec,
) -> Result<(), String> {
    let InteractionPluginSpec {
        physics_state_resource,
        frame_resource,
        namespace,
        missing_error,
        init_sys,
        after_init,
        reconcile_sys,
        after_reconcile,
        observe_sys,
        after_step,
        initialize,
        reconcile,
        sample,
        validate_restored,
    } = spec;
    if builder.resource_scope(physics_state_resource).is_none()
        || !builder.model_registry().contains(BEHAVIOR)
    {
        return Err(missing_error.into());
    }
    if builder.resource_scope(frame_resource).is_none() {
        register_interaction_types::<D>(builder, frame_resource, namespace)?;
    }
    builder.add_startup_system(
        engine_core::SystemDescriptor::new(init_sys)
            .after(after_init)
            .reads(BEHAVIOR)
            .reads(physics_state_resource)
            .writes(frame_resource),
        initialize,
    )?;
    builder.add_reconcile_system(
        engine_core::SystemDescriptor::new(reconcile_sys)
            .after(after_reconcile)
            .reads(BEHAVIOR)
            .reads(physics_state_resource)
            .writes(frame_resource),
        reconcile,
    )?;
    builder.add_system(
        engine_core::SystemDescriptor::new(observe_sys)
            .after(after_step)
            .after("features.behavior")
            .reads(BEHAVIOR)
            .reads(physics_state_resource)
            .writes(frame_resource),
        sample,
    )?;
    builder.add_restore_validator(validate_restored);
    Ok(())
}

#[doc(hidden)]
pub fn inspect_dimension_interactions<'a, const D: u8>(
    world: &'a EngineWorld,
    missing_error: &str,
) -> Result<&'a InteractionFrame, String> {
    world
        .resource::<DimensionInteractionFrame<D>>()
        .map(|value| &value.frame)
        .ok_or_else(|| missing_error.into())
}

#[doc(hidden)]
pub fn initialize_dimension_interactions<const D: u8>(
    world: &mut EngineWorld,
    context: &TickContext,
    reconcile: impl FnOnce(&mut EngineWorld, &TickContext) -> Result<(), String>,
) -> Result<(), String> {
    world
        .resource_mut::<DimensionInteractionFrame<D>>()
        .unwrap()
        .frame = InteractionFrame {
        initialized_tick: context.tick,
        ..Default::default()
    };
    reconcile(world, context)
}

#[doc(hidden)]
pub fn reconcile_dimension_interactions<const D: u8, S: 'static>(
    world: &mut EngineWorld,
    namespace: &str,
    missing_solver_error: &str,
    missing_frame_error: &str,
    touching: impl Fn(&S, &InteractionPair) -> bool,
) -> Result<(), String> {
    let pairs = world_interaction_pairs(world, namespace)?;
    let state = world.resource::<S>().ok_or(missing_solver_error)?;
    let frame = inspect_dimension_interactions::<D>(world, missing_frame_error)?
        .reconcile(pairs, |pair| touching(state, pair));
    world
        .resource_mut::<DimensionInteractionFrame<D>>()
        .unwrap()
        .frame = frame;
    Ok(())
}

#[doc(hidden)]
pub fn sample_dimension_interactions<const D: u8, S: 'static>(
    world: &mut EngineWorld,
    namespace: &str,
    tick: u64,
    missing_solver_error: &str,
    missing_frame_error: &str,
    touching: impl Fn(&S, &InteractionPair) -> bool,
) -> Result<(), String> {
    let pairs = world_interaction_pairs(world, namespace)?;
    let state = world.resource::<S>().ok_or(missing_solver_error)?;
    let frame = inspect_dimension_interactions::<D>(world, missing_frame_error)?.sample(
        pairs,
        tick,
        |pair| touching(state, pair),
    );
    world
        .resource_mut::<DimensionInteractionFrame<D>>()
        .unwrap()
        .frame = frame;
    Ok(())
}

#[doc(hidden)]
pub fn validate_dimension_interactions<const D: u8, S: 'static>(
    world: &EngineWorld,
    namespace: &str,
    missing_solver_error: &str,
    missing_frame_error: &str,
    touching: impl Fn(&S, &InteractionPair) -> bool,
) -> Result<(), String> {
    let pairs = world_interaction_pairs(world, namespace)?;
    let state = world.resource::<S>().ok_or(missing_solver_error)?;
    inspect_dimension_interactions::<D>(world, missing_frame_error)?.validate_completed(
        &pairs,
        world.tick(),
        |pair| touching(state, pair),
    )
}
