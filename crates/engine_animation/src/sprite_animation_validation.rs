use super::*;
use engine_core::EngineWorld;
use engine_model::{Diagnostic, ValidationContext};

pub fn sprite_animation_source_hash(source: &SpriteAnimation) -> Result<String, String> {
    engine_core::canonical_hash(&("engine-sprite-animation-v1", source))
}
const MAX_CACHED_SOURCES: usize = 16;

thread_local! {
    /// Bounded thread-local LRU memo mapping validated `SpriteAnimation`
    /// definitions to their deterministic SHA-256 digests. Pure function of
    /// `SpriteAnimation`: only caches values that have passed
    /// `validate_sprite_animation` and never affects state, snapshots, or
    /// checkpoints.
    static LAST_VALID_SOURCES: std::cell::RefCell<Vec<(SpriteAnimation, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
pub(super) fn with_cached_source_hash<R>(
    source: &SpriteAnimation,
    f: impl FnOnce(&str) -> Result<R, String>,
) -> Result<R, String> {
    LAST_VALID_SOURCES.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(pos) = cache.iter().position(|(cached, _)| cached == source) {
            if pos != 0 {
                cache[..=pos].rotate_right(1);
            }
            return f(&cache[0].1);
        }
        validate_sprite_animation(source)?;
        let hash = sprite_animation_source_hash(source)?;
        if cache.len() >= MAX_CACHED_SOURCES {
            cache.pop();
        }
        cache.insert(0, (source.clone(), hash));
        f(&cache[0].1)
    })
}
/// Zero-allocation caller-local scratch holding the last resolved SHA-256 hex
/// digest on the stack so loops never clone `SpriteAnimation` or allocate a
/// `String` on cache hits in `LAST_VALID_SOURCES`.
pub(super) struct SourceMemo {
    hash_buf: [u8; 64],
    hash_len: usize,
}
impl Default for SourceMemo {
    fn default() -> Self {
        Self {
            hash_buf: [0; 64],
            hash_len: 0,
        }
    }
}
impl SourceMemo {
    pub fn hash(&mut self, source: &SpriteAnimation) -> Result<&str, String> {
        let len = with_cached_source_hash(source, |hash| {
            let bytes = hash.as_bytes();
            debug_assert!(bytes.len() <= self.hash_buf.len());
            self.hash_buf[..bytes.len()].copy_from_slice(bytes);
            Ok(bytes.len())
        })?;
        self.hash_len = len;
        Ok(std::str::from_utf8(&self.hash_buf[..self.hash_len])
            .expect("canonical SHA-256 hex is valid UTF-8"))
    }
}
fn name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}
pub fn validate_sprite_animation(source: &SpriteAnimation) -> Result<(), String> {
    if source.frames.is_empty()
        || source.frames.len() > MAX_SPRITE_FRAMES
        || source.clips.is_empty()
        || source.clips.len() > MAX_SPRITE_CLIPS
        || !source.clips.contains_key(&source.initial_clip)
        || source
            .clips
            .values()
            .map(|clip| clip.frames.len())
            .sum::<usize>()
            > MAX_SPRITE_STEPS
    {
        return Err("Sprite animation needs 1..256 named frames, 1..64 named clips, <=1024 total steps and an existing initial_clip".into());
    }
    for (id, frame) in &source.frames {
        if !name(id) {
            return Err("Sprite frame names require 1..96 printable bytes".into());
        }
        engine_model::validate_sprite_geometry(
            &frame.size.unwrap_or([1.; 2]),
            &frame.pivot,
            &frame.uv_rect,
        )
        .map_err(|error| format!("Frame {id}: {error}"))?;
    }
    for (id, clip) in &source.clips {
        if !name(id) || clip.frames.is_empty() {
            return Err("Sprite clips require a bounded name and at least one frame step".into());
        }
        let mut duration = 0u32;
        for (index, step) in clip.frames.iter().enumerate() {
            if !source.frames.contains_key(&step.frame)
                || step.duration_ticks == 0
                || step.duration_ticks > MAX_SPRITE_CLIP_TICKS
                || step.marker.as_ref().is_some_and(|value| !name(value))
            {
                return Err(format!(
                    "Clip {id} step {index} requires an existing frame, 1..216000 ticks and an optional 1..96-byte marker"
                ));
            }
            duration = duration
                .checked_add(step.duration_ticks)
                .ok_or("Sprite clip duration overflow")?;
        }
        if duration > MAX_SPRITE_CLIP_TICKS {
            return Err(format!("Clip {id} exceeds 216000 ticks"));
        }
    }
    Ok(())
}
pub fn validate_sprite_animation_state(state: &SpriteAnimationState) -> Result<(), String> {
    if !crate::asset_id(&state.source_hash)
        || !name(&state.clip)
        || state.position_ticks > MAX_SPRITE_CLIP_TICKS
        || state.cycles > engine_core::MAX_TICK
    {
        return Err(
            "Sprite animation state has invalid source identity, clip or clock bounds".into(),
        );
    }
    Ok(())
}
pub(super) fn validate_pair_hash(
    source: &SpriteAnimation,
    state: &SpriteAnimationState,
    source_hash: &str,
) -> Result<(), String> {
    validate_sprite_animation_state(state)?;
    if state.source_hash != source_hash {
        return Err(
            "Sprite animation source changed; restart explicitly before advancing or restoring"
                .into(),
        );
    }
    let clip = source
        .clips
        .get(&state.clip)
        .ok_or("Sprite state names a missing clip")?;
    let duration = clip.duration_ticks();
    if state.position_ticks > duration
        || (clip.looped && state.position_ticks == duration)
        || (!clip.looped
            && (state.cycles != 0 || (state.position_ticks == duration && state.playing)))
    {
        return Err(
            "Sprite animation clock disagrees with clip duration, loop or completion".into(),
        );
    }
    Ok(())
}
pub(super) fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut source_memo = SourceMemo::default();
    let mut errors = Vec::new();
    let mut count = 0;
    for (id, entity) in &scene.entities {
        let source = entity.components.get(SPRITE_ANIMATION);
        if source.is_some() {
            count += 1;
            if !entity.components.contains_key("engine.sprite@1") {
                errors.push(Diagnostic::new(
                    "sprite_animation_dependency",
                    format!("/entities/{id}/components/{SPRITE_ANIMATION}"),
                    "Sprite animation requires engine.sprite@1 on the same entity",
                ));
            }
        }
        if entity.components.contains_key(SPRITE_ANIMATION_STATE) {
            let result = (|| {
                let live_source =
                    context.runtime_component::<SpriteAnimation>(id, SPRITE_ANIMATION);
                let decoded_source = if live_source.is_none() {
                    Some(
                        context
                            .decode::<SpriteAnimation>(id, SPRITE_ANIMATION)?
                            .ok_or("Sprite state requires an animation source")?,
                    )
                } else {
                    None
                };
                let source = live_source
                    .or(decoded_source.as_deref())
                    .expect("Resolved animation source");
                let live_state =
                    context.runtime_component::<SpriteAnimationState>(id, SPRITE_ANIMATION_STATE);
                let decoded_state = if live_state.is_none() {
                    Some(
                        context
                            .decode::<SpriteAnimationState>(id, SPRITE_ANIMATION_STATE)?
                            .ok_or("Sprite state is missing")?,
                    )
                } else {
                    None
                };
                let state = live_state
                    .or(decoded_state.as_deref())
                    .expect("Resolved animation state");
                let hash = source_memo.hash(source)?;
                validate_pair_hash(source, state, hash)
            })();
            if let Err(error) = result {
                errors.push(Diagnostic::new(
                    "sprite_animation_state",
                    format!("/entities/{id}/components/{SPRITE_ANIMATION_STATE}"),
                    error,
                ));
            }
        }
    }
    if count > MAX_ANIMATED_SPRITES {
        errors.push(Diagnostic::new(
            "sprite_animation_limit",
            "/entities",
            "At most 4096 animated sprites per scene",
        ));
    }
    errors
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let mut source_memo = SourceMemo::default();
    if world.iter::<SpriteAnimation>().count() > MAX_ANIMATED_SPRITES {
        return Err("At most 4096 animated sprites per world".into());
    }
    let world_tick = world.tick();
    for (view, source) in world.iter_views_with::<SpriteAnimation>() {
        if view.get::<engine_core::Sprite>().is_none() {
            return Err("Sprite animation requires a Sprite".into());
        }
        if let Some(state) = view.get::<SpriteAnimationState>() {
            validate_pair_hash(source, state, source_memo.hash(source)?)?;
            if state.cycles > world_tick {
                return Err("Sprite cycles exceed the world clock".into());
            }
        }
    }
    if world
        .iter_views_with::<SpriteAnimationState>()
        .any(|(view, _)| view.get::<SpriteAnimation>().is_none())
    {
        return Err("Sprite animation state has no source".into());
    }
    Ok(())
}
