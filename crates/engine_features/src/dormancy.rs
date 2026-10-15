//! Absolute world-clock declarations. Local clip/audio/particle age clocks freeze
//! while dormant; only producer timestamps and delivery deadlines are rebased.
use crate::*;
use engine_core::{ClockFields, EngineBuilder};
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    macro_rules! component {
        ($ty:ty, $name:expr, $($path:literal),+) => {
            builder.register_component_clock_fields::<$ty>($name, ClockFields::new(&[$($path),+]))?;
        };
    }
    component!(
        MotionWarpState,
        MOTION_WARP_STATE,
        "/sampled_tick",
        "/source/sampled_tick"
    );
    component!(FullBodyIkState, FULL_BODY_IK_STATE, "/sampled_tick");
    component!(
        BehaviorTreeState,
        BEHAVIOR_TREE_STATE,
        "/admitted_tick",
        "/sampled_tick"
    );
    component!(FootPlantState, FOOT_PLANT_STATE, "/sampled_tick");
    component!(
        JointConstraintState,
        JOINT_CONSTRAINT_STATE,
        "/sampled_tick"
    );
    component!(TwoBoneIkState, TWO_BONE_IK_STATE, "/sampled_tick");
    component!(MorphAnimationState, MORPH_ANIMATION_STATE, "/sampled_tick");
    component!(AnimationBlendState, ANIMATION_BLEND_STATE, "/sampled_tick");
    component!(
        AnimationMachineState,
        ANIMATION_MACHINE_STATE,
        "/changed_tick"
    );
    component!(
        AnimationControllerState,
        ANIMATION_CONTROLLER_STATE,
        "/decision/tick"
    );
    component!(RootMotionState, ROOT_MOTION_STATE, "/sampled_tick");
    component!(ParticleState, PARTICLE_STATE, "/particles/*/born_tick");
    component!(
        TrailState,
        TRAIL_STATE,
        "/admitted_tick",
        "/points/*/born_tick"
    );
    component!(UiWidgetState, UI_WIDGET_STATE, "/last_edit/tick");
    component!(
        BehaviorState,
        BEHAVIOR_STATE,
        "/entered_tick",
        "/hierarchy/*/entered_tick"
    );
    component!(
        AnimationObservations,
        ANIMATION_OBSERVATIONS,
        "/streams/*/frames/*/tick"
    );
    builder.register_resource_clock_fields::<BehaviorSignals>(
        BEHAVIOR_SIGNALS,
        ClockFields::new(&["/pending/*/delivery_tick"]),
    )?;
    builder.register_resource_clock_fields::<SequenceCueFrame>(
        SEQUENCE_CUES,
        ClockFields::new(&["/tick"]),
    )?;
    Ok(())
}
