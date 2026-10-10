//! Typed playback controls and lossless, bounded animation occurrences for behaviors.
pub(crate) mod observations;
mod registry;
mod tiles;

pub use observations::{
    ANIMATION_OBSERVATIONS, AnimationObservationFrame, AnimationObservationStream,
    AnimationObservations, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
    MAX_ANIMATION_OCCURRENCES, animation_occurred, validate_animation_observations,
};
pub(crate) use observations::{begin_frame, ensure_stream, record, register, validate_world};
pub use registry::register_animation_behaviors;
