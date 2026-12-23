//! Named atlas frames and fixed-tick clips. Authored sprites never become playback state.
use engine_core::{Component, EngineBuilder, PresentationModifierScope};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

#[path = "sprite_animation_live_validation.rs"]
mod live_validation;
#[path = "sprite_animation_preview.rs"]
mod preview;
#[path = "sprite_animation_runtime.rs"]
mod runtime;
#[path = "sprite_animation_validation.rs"]
mod validation;
pub use preview::{SpriteAnimationPreview, preview_sprite_animation};
pub use runtime::{
    SpriteFlipbook, SpriteFlipbookSample, sample_sprite_clip_at, sprite_frame, sprite_pause,
    sprite_play, sprite_restart, sprite_seek, sprite_set_clip, sprite_set_flips,
};
pub(crate) use runtime::{initialize, update, update_parallel};
pub(crate) use validation::validate_world;
pub use validation::{
    sprite_animation_source_hash, validate_sprite_animation, validate_sprite_animation_state,
};

pub const SPRITE_ANIMATION: &str = "engine.sprite_animation@1";
pub const SPRITE_ANIMATION_STATE: &str = "engine.sprite_animation_state@1";
pub const MAX_SPRITE_FRAMES: usize = 256;
pub const MAX_SPRITE_CLIPS: usize = 64;
pub const MAX_SPRITE_STEPS: usize = 1024;
pub const MAX_SPRITE_CLIP_TICKS: u32 = 216000;
pub const MAX_ANIMATED_SPRITES: usize = 4096;
fn centered() -> [f32; 2] {
    [0.5; 2]
}
fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteAnimationFrame {
    /// Normalized [left, top, right, bottom] atlas rectangle.
    pub uv_rect: [f32; 4],
    /// Normalized geometric anchor measured from the sprite's bottom-left.
    #[serde(default = "centered")]
    pub pivot: [f32; 2],
    /// Optional world dimensions; otherwise use the authored Sprite size.
    #[serde(default)]
    pub size: Option<[f32; 2]>,
    #[serde(default)]
    pub flip_x: bool,
    #[serde(default)]
    pub flip_y: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SpriteAnimationStep {
    pub frame: String,
    pub duration_ticks: u32,
    /// Emitted when ordinary playback enters this step, including loop wrap.
    #[serde(default)]
    pub marker: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SpriteAnimationClip {
    pub frames: Vec<SpriteAnimationStep>,
    #[serde(default)]
    pub looped: bool,
}
impl SpriteAnimationClip {
    /// Call after source validation; validated sums fit within 216000 ticks.
    pub fn duration_ticks(&self) -> u32 {
        self.frames.iter().map(|frame| frame.duration_ticks).sum()
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteAnimation {
    pub frames: BTreeMap<String, SpriteAnimationFrame>,
    pub clips: BTreeMap<String, SpriteAnimationClip>,
    pub initial_clip: String,
    #[serde(default = "enabled")]
    pub autoplay: bool,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SpriteAnimationState {
    pub source_hash: String,
    pub clip: String,
    pub position_ticks: u32,
    pub cycles: u64,
    pub playing: bool,
    /// XOR with the authored sprite and sampled frame flags; no clip restart.
    pub flip_x: bool,
    pub flip_y: bool,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<SpriteAnimation>(SPRITE_ANIMATION, json!({
        "description":"Named atlas frames and deterministic integer-tick clips. Projects current frame into presentation without modifying the authored Sprite. UVs start at image top-left; pivots start at geometric bottom-left.",
        "requires":["engine.sprite@1"],
        "limits":{"animated_entities":MAX_ANIMATED_SPRITES,"frames":MAX_SPRITE_FRAMES,"clips":MAX_SPRITE_CLIPS,"total_steps":MAX_SPRITE_STEPS,"clip_ticks":MAX_SPRITE_CLIP_TICKS},
        "fields":{
            "frames":{"type":"object","values":{"uv_rect":"[left,top,right,bottom] in 0..1, positive area","pivot":"[x,y] in 0..1, default [0.5,0.5]","size":"optional [width,height] in 0.001..1000","flip_x":"boolean default false","flip_y":"boolean default false"}},
            "clips":{"type":"object","values":{"frames":"ordered nonempty array of {frame:named frame,duration_ticks:1..216000,marker?:bounded string}","looped":"boolean default false"}},
            "initial_clip":{"type":"string","max_length":96},"autoplay":{"type":"boolean","default":true}
        }
    }),validate_sprite_animation)?;
    builder.register_component::<SpriteAnimationState>(SPRITE_ANIMATION_STATE, json!({
        "scope":"runtime","requires":[SPRITE_ANIMATION],
        "description":"Complete clip clock, source identity and flip overrides. Seek emits no skipped markers; nonloop completion samples its last frame. Restore rejects changed source, missing clips and impossible clocks.",
        "fields":{"source_hash":"sha256","clip":"named clip","position_ticks":"integer 0..216000","cycles":"integer <= engine maximum tick","playing":"boolean","flip_x":"boolean","flip_y":"boolean"}
    }),validate_sprite_animation_state)?;
    let registry = builder.model_registry_mut();
    registry.share_identical_component_decode::<SpriteAnimation>(SPRITE_ANIMATION)?;
    registry.share_identical_component_decode::<SpriteAnimationState>(SPRITE_ANIMATION_STATE)?;
    registry.register_context_scene_validator(
        "engine.sprite_animation.scene@1",
        validation::validate_scene,
    )?;
    builder.enable_runtime_component_validation::<SpriteAnimation>(
        SPRITE_ANIMATION,
        live_validation::eligible,
    )?;
    builder.enable_runtime_component_hash::<SpriteAnimation>(SPRITE_ANIMATION)?;
    builder.enable_runtime_component_validation::<SpriteAnimationState>(
        SPRITE_ANIMATION_STATE,
        live_validation::state_eligible,
    )?;
    builder.enable_runtime_component_hash::<SpriteAnimationState>(SPRITE_ANIMATION_STATE)?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.sprite_animation.scene@1",
            &[SPRITE_ANIMATION, SPRITE_ANIMATION_STATE],
            &[],
            false,
            false,
        )?;
    builder.register_scene_validator_live_guard(
        "engine.sprite_animation.scene@1",
        &[SPRITE_ANIMATION_STATE],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            let Some(state) = view.get::<SpriteAnimationState>() else {
                return true;
            };
            let Some(source) = view.get::<SpriteAnimation>() else {
                return false;
            };
            validation::with_cached_source_hash(source, |hash| {
                validation::validate_pair_hash(source, state, hash)
            })
            .is_ok()
        },
    )?;
    // RowLocal (CONT-5): `project` reads only the row and its own entity's
    // `SpriteAnimation` and `SpriteAnimationState` (the source memo is a pure cache).
    builder.add_scoped_presentation_modifier_when_present(
        "engine.sprite_animation.presentation@1",
        PresentationModifierScope::RowLocal,
        SPRITE_ANIMATION,
        runtime::project,
    )?;
    Ok(())
}

impl engine_core::CheckedComponentEncoder for SpriteAnimationState {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        let SpriteAnimationState {
            source_hash,
            clip,
            position_ticks,
            cycles,
            playing,
            flip_x,
            flip_y,
        } = self;
        let mut map = serde_json::Map::new();
        map.insert(
            "source_hash".into(),
            serde_json::Value::String(source_hash.clone()),
        );
        map.insert("clip".into(), serde_json::Value::String(clip.clone()));
        map.insert(
            "position_ticks".into(),
            serde_json::Value::Number((*position_ticks).into()),
        );
        map.insert(
            "cycles".into(),
            engine_core::u64_to_json_checked(*cycles, name)?,
        );
        map.insert("playing".into(), serde_json::Value::Bool(*playing));
        map.insert("flip_x".into(), serde_json::Value::Bool(*flip_x));
        map.insert("flip_y".into(), serde_json::Value::Bool(*flip_y));
        Ok(serde_json::Value::Object(map))
    }
}
