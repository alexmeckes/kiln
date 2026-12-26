//! Deterministic audio sources, cue/bus/music mixer, spatial environments,
//! acoustic rooms, and physics occlusion contracts. Device playback stays in hosts.
#![forbid(unsafe_code)]
pub mod audio;
pub mod audio_mixer;
pub mod foley;

pub use audio::*;
pub use audio_mixer::*;
pub use foley::*;

pub const AUDIO_SOURCE: &str = "engine.audio_source@1";
pub const AUDIO_STATE: &str = "engine.audio_state@1";

pub(crate) fn asset_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[doc(hidden)]
pub mod __audio_internal {
    use engine_core::{EngineBuilder, EngineWorld, TickContext};

    pub fn audio_initialize(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::audio::initialize(world, ctx)
    }
    pub fn audio_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::audio::update(world, ctx)
    }
    pub fn audio_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::audio::update_parallel(world, ctx, out)
    }
    pub fn audio_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::audio::validate_world(world)
    }
    pub fn mixer_register(builder: &mut EngineBuilder) -> Result<(), String> {
        crate::audio_mixer::register(builder)
    }
    pub fn mixer_initialize(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::audio_mixer::initialize(world, ctx)
    }
    pub fn mixer_update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
        crate::audio_mixer::update(world, ctx)
    }
    pub fn mixer_update_parallel(
        world: &engine_core::ReadWorld<'_>,
        ctx: &TickContext,
        out: &mut engine_core::ParallelWriteBuffer<'_>,
    ) -> Result<(), String> {
        crate::audio_mixer::update_parallel(world, ctx, out)
    }
    pub fn mixer_validate_world(world: &EngineWorld) -> Result<(), String> {
        crate::audio_mixer::validate_world(world)
    }
    pub fn mixer_play_cue_on_state(
        source: &crate::AudioMixer,
        existing: Option<&crate::AudioMixerState>,
        cue_name: &str,
        options: crate::AudioPlayOptions,
    ) -> Result<(crate::AudioMixerState, crate::AudioDecision), String> {
        crate::audio_mixer::play_cue_on_state(source, existing, cue_name, options)
    }
}
