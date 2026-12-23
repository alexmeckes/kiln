//! Optional behavior subscriptions over complete, authoritative solver pairs.
use engine_core::{EngineBuilder, EngineWorld, Plugin, TickContext};
use engine_features::behavior::BehaviorRegistry;
use engine_features::behavior::interaction::{
    DimensionInteractionFrame, InteractionFrame, InteractionKind, InteractionPair,
    InteractionPluginSpec, initialize_dimension_interactions, inspect_dimension_interactions,
    reconcile_dimension_interactions, register_interaction_conditions, register_interaction_plugin,
    register_interaction_types, sample_dimension_interactions, validate_dimension_interactions,
};

pub const PHYSICS2D_INTERACTION_FRAME: &str = "engine.physics2d.behavior_interactions@1";
const MISSING_FRAME: &str = "Missing Physics2dBehaviorPlugin interaction observations";

pub type Physics2dInteractionFrame = DimensionInteractionFrame<2>;

fn declare_interaction_validator(builder: &mut EngineBuilder) -> Result<(), String> {
    let registry = builder.model_registry_mut();
    registry.declare_builtin_scene_validator_reads(
        PHYSICS2D_INTERACTION_FRAME,
        &[],
        &[(
            &[engine_features::behavior::BEHAVIOR],
            &[engine_features::behavior::BEHAVIOR],
        )],
        Some(&[engine_features::behavior::BEHAVIOR]),
    )?;
    registry.declare_builtin_scene_validator_watch(
        PHYSICS2D_INTERACTION_FRAME,
        &[engine_features::behavior::BEHAVIOR],
        &[],
        false,
        false,
    )
}

/// Authoring schemas and subscription capacity checks without executing physics.
pub struct Physics2dBehaviorTypesPlugin;
impl Plugin for Physics2dBehaviorTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        register_interaction_types::<2>(builder, PHYSICS2D_INTERACTION_FRAME, "physics2d")?;
        declare_interaction_validator(builder)
    }
}

/// Install after the behavior scheduler and the solver. Register the conditions in the
/// behavior registry before installing FeaturesPlugin. Only explicitly bound
/// pairs are retained; diagnostics event-ring capacity never affects delivery.
pub struct Physics2dBehaviorPlugin;
impl Plugin for Physics2dBehaviorPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        register_interaction_plugin::<2>(
            builder,
            InteractionPluginSpec {
                physics_state_resource: crate::PHYSICS2D_STATE,
                frame_resource: PHYSICS2D_INTERACTION_FRAME,
                namespace: "physics2d",
                missing_error: "Physics2dBehaviorPlugin requires feature types and Physics2dPlugin first",
                init_sys: "physics2d.behavior.initialize",
                after_init: "physics2d.initialize",
                reconcile_sys: "physics2d.behavior.reconcile",
                after_reconcile: "physics2d.reconcile",
                observe_sys: "physics2d.behavior.observe",
                after_step: "physics2d.step",
                initialize,
                reconcile,
                sample,
                validate_restored,
            },
        )?;
        declare_interaction_validator(builder)
    }
}

pub fn register_physics2d_behaviors(registry: &mut BehaviorRegistry) -> Result<(), String> {
    register_interaction_conditions(
        registry,
        "physics2d",
        PHYSICS2D_INTERACTION_FRAME,
        crate::RIGID_BODY2D,
        crate::COLLIDER2D,
        |world, pair, phase, context| {
            inspect_physics2d_interactions(world)?.matches(pair, phase, context.tick)
        },
    )
}

pub fn inspect_physics2d_interactions(world: &EngineWorld) -> Result<&InteractionFrame, String> {
    inspect_dimension_interactions::<2>(world, MISSING_FRAME)
}

fn touching(state: &crate::state::PhysicsState, pair: &InteractionPair) -> bool {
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
    initialize_dimension_interactions::<2>(world, context, reconcile)
}

fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    reconcile_dimension_interactions::<2, crate::state::PhysicsState>(
        world,
        "physics2d",
        "Missing physics2d solver state",
        MISSING_FRAME,
        touching,
    )
}

fn sample(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    sample_dimension_interactions::<2, crate::state::PhysicsState>(
        world,
        "physics2d",
        context.tick,
        "Missing physics2d solver state",
        MISSING_FRAME,
        touching,
    )
}

fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    validate_dimension_interactions::<2, crate::state::PhysicsState>(
        world,
        "physics2d",
        "Missing physics2d solver state",
        MISSING_FRAME,
        touching,
    )
}
