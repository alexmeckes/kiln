//! Integer tile clocks sample presentation after terrain selection. Semantic map
//! cells, authored atlas indices, and fixed collision never become playback state.
use crate::LevelMap;
use engine_core::{Component, EngineBuilder, PresentationModifierScope};
use serde::{Deserialize, Serialize};
use serde_json::json;

mod preview;
mod runtime;
mod schema;
mod validation;
pub use preview::{TileAnimationPreview, preview_tile_animation};
pub use runtime::{
    TileAnimationCell, TileAnimationSample, sample_tile_animation, tile_animation_pause,
    tile_animation_play, tile_animation_restart, tile_animation_seek,
};
pub(crate) use runtime::{initialize, sampled_frames, update_parallel};
pub use schema::tile_frame_animations_schema;
pub use validation::{tile_animation_source_hash, validate_tile_animation_state};
pub(crate) use validation::{validate_definitions, validate_seek_position, validate_world};

pub const TILE_ANIMATION_STATE: &str = "engine.tile_animation_state@1";
pub const MAX_TILE_ANIMATIONS: usize = 64;
pub const MAX_TILE_ANIMATION_STEPS: usize = 1024;
pub const MAX_TILE_ANIMATION_TICKS: u32 = 216_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileAnimationStep {
    pub frame: u32,
    pub duration_ticks: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileAnimationClip {
    pub frames: Vec<TileAnimationStep>,
    #[serde(default)]
    pub looped: bool,
}
impl TileAnimationClip {
    /// Only validated definitions may be sampled; their total fits within u32.
    pub fn duration_ticks(&self) -> u32 {
        self.frames.iter().map(|step| step.duration_ticks).sum()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileFrameAnimation {
    pub base_frame: u32,
    pub clip: TileAnimationClip,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileAnimationState {
    pub source_hash: String,
    /// One map clock synchronizes every occurrence of each resolved base frame.
    /// Each clip applies its own duration, looping or holding at its endpoint.
    pub position_ticks: u64,
    pub playing: bool,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TileAnimationState>(TILE_ANIMATION_STATE, json!({
        "scope":"runtime", "requires":[crate::LEVEL_MAP],
        "description":"Source-bound shared map clock. Terrain selects a base atlas frame, then one matching frame animation samples presentation only. Every declared animation participates, including currently unplaced frames. Missing state means initial playback until next update; retained state is preserved during zero-delta admission.",
        "fields":{"source_hash":"sha256 of texture, atlas dimensions, animation definitions and autoplay", "position_ticks":{"type":"integer","minimum":0,"maximum":engine_core::MAX_TICK},"playing":"boolean; terminal maps containing only nonloops are paused"},
        "limits":{"clips":MAX_TILE_ANIMATIONS,"total_steps":MAX_TILE_ANIMATION_STEPS,"clip_ticks":MAX_TILE_ANIMATION_TICKS}
    }), validate_tile_animation_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.tile_animation.scene@1", validation::validate_scene)?;
    // RowLocal (CONT-5): `project` reads only the row and its own entity's `LevelMap`
    // and `TileAnimationState` (the shared clock lives on the map entity itself).
    builder.add_scoped_presentation_modifier_when_present(
        "engine.tile_animation.presentation@1",
        PresentationModifierScope::RowLocal,
        crate::LEVEL_MAP,
        runtime::project,
    )?;
    Ok(())
}

pub(super) fn initial(source: &LevelMap) -> Result<TileAnimationState, String> {
    validation::validate_source(source)?;
    Ok(TileAnimationState {
        source_hash: tile_animation_source_hash(source)?,
        position_ticks: 0,
        playing: source.animation_autoplay,
    })
}

pub(super) fn terminal(source: &LevelMap, ticks: u64) -> bool {
    source.tileset.frame_animations.iter().all(|animation| {
        let clip = &animation.clip;
        !clip.looped && ticks >= u64::from(clip.duration_ticks())
    })
}
