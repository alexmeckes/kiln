//! Optional behavior subscriptions over complete, authoritative solver pairs.
use engine_core::{EngineBuilder, EngineWorld, Plugin, TickContext};
use engine_features::behavior::BehaviorRegistry;
use engine_features::behavior::interaction::{
    DimensionInteractionFrame, InteractionFrame, InteractionKind, InteractionPair,
    InteractionPluginSpec, initialize_dimension_interactions, inspect_dimension_interactions,
    reconcile_dimension_interactions, register_interaction_conditions, register_interaction_plugin,
    register_interaction_types, sample_dimension_interactions, validate_dimension_interactions,
};

pub const PHYSICS_INTERACTION_FRAME: &str = "engine.physics.behavior_interactions@1";
const MISSING_FRAME: &str = "Missing PhysicsBehaviorPlugin interaction observations";

pub type PhysicsInteractionFrame = DimensionInteractionFrame<3>;

fn declare_interaction_validator(builder: &mut EngineBuilder) -> Result<(), String> {
    let registry = builder.model_registry_mut();
    registry.declare_builtin_scene_validator_reads(
        PHYSICS_INTERACTION_FRAME,
        &[],
        &[(
            &[engine_features::behavior::BEHAVIOR],
            &[engine_features::behavior::BEHAVIOR],
        )],
        Some(&[engine_features::behavior::BEHAVIOR]),
    )?;
    registry.declare_builtin_scene_validator_watch(
        PHYSICS_INTERACTION_FRAME,
        &[engine_features::behavior::BEHAVIOR],
        &[],
        false,
        false,
    )
}

/// Authoring schemas and subscription capacity checks without executing physics.
pub struct PhysicsBehaviorTypesPlugin;
impl Plugin for PhysicsBehaviorTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        register_interaction_types::<3>(builder, PHYSICS_INTERACTION_FRAME, "physics")?;
        declare_interaction_validator(builder)
    }
}

/// Install after the behavior scheduler and the solver. Register the conditions in the
/// behavior registry before installing FeaturesPlugin. Only explicitly bound
/// pairs are retained; diagnostics event-ring capacity never affects delivery.
pub struct PhysicsBehaviorPlugin;
impl Plugin for PhysicsBehaviorPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        register_interaction_plugin::<3>(
            builder,
            InteractionPluginSpec {
                physics_state_resource: crate::PHYSICS_STATE,
                frame_resource: PHYSICS_INTERACTION_FRAME,
                namespace: "physics",
                missing_error: "PhysicsBehaviorPlugin requires feature types and PhysicsPlugin first",
                init_sys: "physics.behavior.initialize",
                after_init: "physics.initialize",
                reconcile_sys: "physics.behavior.reconcile",
                after_reconcile: "physics.reconcile",
                observe_sys: "physics.behavior.observe",
                after_step: "physics.step",
                initialize,
                reconcile,
                sample,
                validate_restored,
            },
        )?;
        declare_interaction_validator(builder)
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
    inspect_dimension_interactions::<3>(world, MISSING_FRAME)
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
    initialize_dimension_interactions::<3>(world, context, reconcile)
}

fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    reconcile_dimension_interactions::<3, crate::PhysicsState>(
        world,
        "physics",
        "Missing physics solver state",
        MISSING_FRAME,
        touching,
    )
}

fn sample(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    sample_dimension_interactions::<3, crate::PhysicsState>(
        world,
        "physics",
        context.tick,
        "Missing physics solver state",
        MISSING_FRAME,
        touching,
    )
}

fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    validate_dimension_interactions::<3, crate::PhysicsState>(
        world,
        "physics",
        "Missing physics solver state",
        MISSING_FRAME,
        touching,
    )
}
