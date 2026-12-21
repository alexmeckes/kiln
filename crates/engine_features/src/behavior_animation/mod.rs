//! Typed playback controls and lossless, bounded animation occurrences for behaviors.
pub(crate) use engine_animation::animation_observations as observations;
mod registry;
mod tiles;

pub(crate) use engine_animation::__animation_internal::{
    observations_register as register, observations_validate_world as validate_world,
};
pub use observations::{
    ANIMATION_OBSERVATIONS, AnimationObservationFrame, AnimationObservationStream,
    AnimationObservations, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
    MAX_ANIMATION_OCCURRENCES, animation_occurred, validate_animation_observations,
};
pub use registry::register_animation_behaviors;
