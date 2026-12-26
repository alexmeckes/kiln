//! Deterministic keyframe animation, skeletal rigs, blend trees/spaces, animation
//! controllers/state machines, two-bone & full-body IK, foot planting, pose constraints,
//! morph targets, root motion, motion warping, sprite animation, and animation observations.
#![forbid(unsafe_code)]
pub mod animation;
pub mod animation_blend;
pub mod animation_controller;
pub mod animation_lod;
pub mod animation_machine;
pub mod animation_observations;
pub mod foot_plant;
pub mod full_body_ik;
pub mod ik;
pub mod morph_animation;
pub mod motion_warp;
pub mod pose_constraints;
pub mod rig;
pub mod root_motion;
pub mod simd_pose;
pub mod skeleton_pose;
pub mod sprite_animation;
pub(crate) mod world_read;

#[doc(hidden)]
pub use animation_observations as behavior_animation;

pub(crate) mod parallel {
    pub use engine_model::parallel::{try_for_each_chunk_mut, worker_count};
}

pub use animation::*;
pub use animation_blend::*;
pub use animation_controller::*;
pub use animation_lod::*;
pub use animation_machine::*;
pub use animation_observations::{
    ANIMATION_OBSERVATIONS, AnimationObservationFrame, AnimationObservationStream,
    AnimationObservations, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
    MAX_ANIMATION_OCCURRENCES, animation_occurred, validate_animation_observations,
};
pub use foot_plant::*;
pub use full_body_ik::*;
pub use ik::*;
pub use morph_animation::*;
pub use motion_warp::*;
pub use pose_constraints::*;
pub use rig::*;
pub use root_motion::*;
pub use simd_pose::*;
pub use skeleton_pose::*;
pub use sprite_animation::*;

pub const ANIMATION: &str = "engine.animation@1";
pub const ANIMATION_STATE: &str = "engine.animation_state@1";

pub(crate) const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;
pub(crate) const SAFE_WIRE_F64_LIMIT: f64 = 9_007_199_254_740_991.0;
pub(crate) const SAFE_WIRE_U64_LIMIT: u64 = 9_007_199_254_740_991;

#[inline]
pub(crate) fn wire_f32(v: f32) -> bool {
    v.abs() < SAFE_WIRE_F32_LIMIT
}

#[inline]
pub(crate) fn wire_f64(v: f64) -> bool {
    v.is_finite() && v.abs() <= SAFE_WIRE_F64_LIMIT
}

#[inline]
pub(crate) fn wire_u64(v: u64) -> bool {
    v <= SAFE_WIRE_U64_LIMIT
}

#[inline]
pub(crate) fn wire_transform(t: &engine_core::Transform) -> bool {
    t.translation
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|&v| wire_f32(v))
}

pub(crate) fn asset_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[doc(hidden)]
pub mod __animation_internal {
    use engine_core::{EngineBuilder, EngineWorld, TickContext};

    pub fn animation_initialize(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::animation::initialize(world, ctx)
    }
    pub fn animation_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::animation::update(world, ctx)
    }
    pub fn animation_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::animation::update_parallel(world, ctx, out)
    }
    pub fn animation_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::animation::validate_world(world)
    }
    pub fn rig_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::rig::register(builder)
    }
    pub fn rig_initialize(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::rig::initialize(world, ctx)
    }
    pub fn rig_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::rig::update(world, ctx)
    }
    pub fn rig_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::rig::update_parallel(world, ctx, out)
    }
    pub fn rig_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::rig::validate_world(world)
    }
    pub fn animation_lod_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::animation_lod::register(builder)
    }
    pub fn animation_lod_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::animation_lod::validate_world(world)
    }
    pub fn skeleton_pose_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::skeleton_pose::register(builder)
    }
    pub fn skeleton_pose_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::skeleton_pose::validate_world(world)
    }
    pub fn morph_animation_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::morph_animation::register(builder)
    }
    pub fn morph_animation_initialize(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::morph_animation::initialize(world, ctx)
    }
    pub fn morph_animation_update(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::morph_animation::update(world, ctx)
    }
    pub fn morph_animation_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::morph_animation::update_parallel(world, ctx, out)
    }
    pub fn morph_animation_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::morph_animation::validate_world(world)
    }
    pub fn ik_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::ik::register(builder)
    }
    pub fn ik_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::ik::validate_world(world)
    }
    pub fn full_body_ik_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::full_body_ik::register(builder)
    }
    pub fn foot_plant_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::foot_plant::register(builder)
    }
    pub fn pose_constraints_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::pose_constraints::register(builder)
    }
    pub fn animation_machine_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::animation_machine::register(builder)
    }
    pub fn animation_machine_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::animation_machine::initialize(world)
    }
    pub fn animation_machine_update(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::animation_machine::update(world, ctx)
    }
    pub fn animation_machine_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::animation_machine::update_parallel(world, ctx, out)
    }
    pub fn animation_machine_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::animation_machine::validate_world(world)
    }
    pub fn animation_blend_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::animation_blend::register(builder)
    }
    pub fn animation_blend_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::animation_blend::initialize(world)
    }
    pub fn animation_blend_update(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::animation_blend::update(world, ctx)
    }
    pub fn animation_blend_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::animation_blend::update_parallel(world, ctx, out)
    }
    pub fn animation_blend_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::animation_blend::validate_world(world)
    }
    pub fn animation_controller_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::animation_controller::register(builder)
    }
    pub fn animation_controller_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::animation_controller::initialize(world)
    }
    pub fn animation_controller_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::animation_controller::validate_world(world)
    }
    pub fn root_motion_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::root_motion::register(builder)
    }
    pub fn root_motion_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::root_motion::validate_world(world)
    }
    pub fn motion_warp_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::motion_warp::register(builder)
    }
    pub fn motion_warp_initialize(world: &mut EngineWorld) -> Result<(), String> {
        crate::motion_warp::initialize(world)
    }
    pub fn motion_warp_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::motion_warp::update(world, ctx)
    }
    pub fn motion_warp_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::motion_warp::update_parallel(world, ctx, out)
    }
    pub fn motion_warp_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::motion_warp::validate_world(world)
    }
    pub fn sprite_animation_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::sprite_animation::register(builder)
    }
    pub fn sprite_animation_initialize(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::sprite_animation::initialize(world, ctx)
    }
    pub fn sprite_animation_update(
        world: &mut EngineWorld,
        ctx: &TickContext,
    ) -> Result<(), String> {
        crate::sprite_animation::update(world, ctx)
    }
    pub fn sprite_animation_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::sprite_animation::update_parallel(world, ctx, out)
    }
    pub fn sprite_animation_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::sprite_animation::validate_world(world)
    }
    pub fn observations_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::animation_observations::register(builder)
    }
    pub fn observations_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::animation_observations::validate_world(world)
    }
}
