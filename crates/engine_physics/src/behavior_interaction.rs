//! Optional behavior subscriptions over complete, authoritative solver pairs.
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_features::behavior::interaction::{
    InteractionFrame, InteractionKind, InteractionPair, register_interaction_conditions,
    scene_interaction_pairs, world_interaction_pairs,
};
use engine_features::behavior::{BEHAVIOR, BehaviorRegistry};
use serde::{Deserialize, Serialize};

pub const PHYSICS_INTERACTION_FRAME: &str = "engine.physics.behavior_interactions@1";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PhysicsInteractionFrame {
    pub frame: InteractionFrame,
}

/// Authoring schemas and subscription capacity checks without executing physics.
pub struct PhysicsBehaviorTypesPlugin;
impl Plugin for PhysicsBehaviorTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(
            PHYSICS_INTERACTION_FRAME,
            PhysicsInteractionFrame::default(),
            |value| value.frame.validate(),
        )?;
        builder.register_resource_clock_fields::<PhysicsInteractionFrame>(
            PHYSICS_INTERACTION_FRAME,
            engine_core::ClockFields::new(&["/frame/initialized_tick", "/frame/tick"]),
        )?;
        builder.model_registry_mut().register_scene_validator(
            "engine.physics.behavior_interactions@1",
            |scene| match scene_interaction_pairs(scene, "physics") {
                Ok(_) => vec![],
                Err(error) => vec![engine_model::Diagnostic::new(
                    "interaction_subscriptions",
                    "/entities",
                    error,
                )],
            },
        )?;
        Ok(())
    }
}

/// Install after the behavior scheduler and the solver. Register the conditions in the
/// behavior registry before installing FeaturesPlugin. Only explicitly bound
/// pairs are retained; diagnostics event-ring capacity never affects delivery.
pub struct PhysicsBehaviorPlugin;
impl Plugin for PhysicsBehaviorPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.resource_scope(crate::PHYSICS_STATE).is_none()
            || !builder.model_registry().contains(BEHAVIOR)
        {
            return Err(
                "PhysicsBehaviorPlugin requires feature types and PhysicsPlugin first".into(),
            );
        }
        if builder.resource_scope(PHYSICS_INTERACTION_FRAME).is_none() {
            PhysicsBehaviorTypesPlugin.build(builder)?;
        }
        builder.add_startup_system(
            SystemDescriptor::new("physics.behavior.initialize")
                .after("physics.initialize")
                .reads(BEHAVIOR)
                .reads(crate::PHYSICS_STATE)
                .writes(PHYSICS_INTERACTION_FRAME),
            initialize,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("physics.behavior.reconcile")
                .after("physics.reconcile")
                .reads(BEHAVIOR)
                .reads(crate::PHYSICS_STATE)
                .writes(PHYSICS_INTERACTION_FRAME),
            reconcile,
        )?;
        builder.add_system(
            SystemDescriptor::new("physics.behavior.observe")
                .after("physics.step")
                .after("features.behavior")
                .reads(BEHAVIOR)
                .reads(crate::PHYSICS_STATE)
                .writes(PHYSICS_INTERACTION_FRAME),
            sample,
        )?;
        builder.add_restore_validator(validate_restored);
        Ok(())
    }
}

pub fn register_physics_behaviors(registry: &mut BehaviorRegistry) -> Result<(), String> {
    register_interaction_conditions(
        registry,
        "physics",
        PHYSICS_INTERACTION_FRAME,
        crate::RIGID_BODY,
        crate::COLLIDER,
        |world, pair, phase, context| {
            inspect_physics_interactions(world)?.matches(pair, phase, context.tick)
        },
    )
}

pub fn inspect_physics_interactions(world: &EngineWorld) -> Result<&InteractionFrame, String> {
    world
        .resource::<PhysicsInteractionFrame>()
        .map(|value| &value.frame)
        .ok_or_else(|| "Missing PhysicsBehaviorPlugin interaction observations".into())
}

fn touching(state: &crate::PhysicsState, pair: &InteractionPair) -> bool {
    let Some(first) = state.links.get(&pair.first) else {
        return false;
    };
    let Some(second) = state.links.get(&pair.second) else {
        return false;
    };
    // Read Rapier itself, not an independently editable observation or event cache.
    match pair.kind {
        InteractionKind::Contact => state
            .world
            .contact_pair(first.collider, second.collider)
            .is_some_and(|pair| pair.has_any_active_contact()),
        InteractionKind::Sensor => state
            .world
            .intersection_pair(first.collider, second.collider)
            .unwrap_or(false),
    }
}

fn initialize(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    world
        .resource_mut::<PhysicsInteractionFrame>()
        .unwrap()
        .frame = InteractionFrame {
        initialized_tick: context.tick,
        ..Default::default()
    };
    reconcile(world, context)
}

fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let pairs = world_interaction_pairs(world, "physics")?;
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver state")?;
    let frame = inspect_physics_interactions(world)?.reconcile(pairs, |pair| touching(state, pair));
    world
        .resource_mut::<PhysicsInteractionFrame>()
        .unwrap()
        .frame = frame;
    Ok(())
}

fn sample(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let pairs = world_interaction_pairs(world, "physics")?;
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver state")?;
    let frame = inspect_physics_interactions(world)?
        .sample(pairs, context.tick, |pair| touching(state, pair));
    world
        .resource_mut::<PhysicsInteractionFrame>()
        .unwrap()
        .frame = frame;
    Ok(())
}

fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    let pairs = world_interaction_pairs(world, "physics")?;
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver state")?;
    inspect_physics_interactions(world)?
        .validate_completed(&pairs, world.tick(), |pair| touching(state, pair))
}
