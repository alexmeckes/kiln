use super::*;
use crate::behavior_animation::{
    self, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
};
use engine_core::{EngineWorld, RenderEntity, TickContext};

fn initial_with_hash(source: &SpriteAnimation, hash: &str) -> SpriteAnimationState {
    SpriteAnimationState {
        source_hash: hash.into(),
        clip: source.initial_clip.clone(),
        position_ticks: 0,
        cycles: 0,
        playing: source.autoplay,
        flip_x: false,
        flip_y: false,
    }
}
fn initial(source: &SpriteAnimation) -> Result<SpriteAnimationState, String> {
    // Trusted systems can mutate typed components after insertion. New sources
    // must be validated before any clip/frame indexing during initialization.
    validation::with_cached_source_hash(source, |hash| Ok(initial_with_hash(source, hash)))
}
fn current<'a>(
    world: &'a EngineWorld,
    id: &str,
) -> Result<(&'a SpriteAnimation, SpriteAnimationState), String> {
    let view = world
        .entity_view(id)
        .ok_or("Entity has no sprite animation")?;
    let source = view
        .get::<SpriteAnimation>()
        .ok_or("Entity has no sprite animation")?;
    validation::with_cached_source_hash(source, |hash| {
        let state = match view.get::<SpriteAnimationState>() {
            Some(existing) => existing.clone(),
            None => initial_with_hash(source, hash),
        };
        validation::validate_pair_hash(source, &state, hash)?;
        Ok((source, state))
    })
}
fn step_at(clip: &SpriteAnimationClip, position: u32) -> usize {
    let mut end = 0;
    for (index, step) in clip.frames.iter().enumerate() {
        end += step.duration_ticks;
        if position < end {
            return index;
        }
    }
    clip.frames.len() - 1
}
/// Sample the authoritative clock without stepping or changing source components.
pub fn sprite_frame<'a>(
    source: &'a SpriteAnimation,
    state: &SpriteAnimationState,
) -> Result<(&'a str, &'a SpriteAnimationFrame), String> {
    validation::with_cached_source_hash(source, |hash| {
        validation::validate_pair_hash(source, state, hash)
    })?;
    let clip = &source.clips[&state.clip];
    let name = &clip.frames[step_at(clip, state.position_ticks)].frame;
    Ok((name, &source.frames[name]))
}
type SpriteEvent = (&'static str, String, Option<AnimationOccurrence>);
#[derive(Serialize)]
struct FrameEventPayload<'a> {
    clip: &'a str,
    cycle: u64,
    frame: &'a str,
    step: usize,
}
#[derive(Serialize)]
struct MarkerEventPayload<'a> {
    clip: &'a str,
    cycle: u64,
    frame: &'a str,
    marker: &'a str,
    step: usize,
}
fn push_frame_events(
    source: &SpriteAnimation,
    clip_name: &str,
    position_ticks: u32,
    cycles: u64,
    events: &mut Vec<SpriteEvent>,
) {
    let clip = &source.clips[clip_name];
    let index = step_at(clip, position_ticks);
    let step = &clip.frames[index];
    events.push((
        "sprite.frame",
        serde_json::to_string(&FrameEventPayload {
            clip: clip_name,
            cycle: cycles,
            frame: &step.frame,
            step: index,
        })
        .expect("serializable sprite.frame payload"),
        None,
    ));
    if let Some(marker) = &step.marker {
        events.push((
            "sprite.marker",
            serde_json::to_string(&MarkerEventPayload {
                clip: clip_name,
                cycle: cycles,
                frame: &step.frame,
                marker,
                step: index,
            })
            .expect("serializable sprite.marker payload"),
            Some(AnimationOccurrence {
                clip: clip_name.into(),
                kind: AnimationOccurrenceKind::Marker,
                marker: Some(marker.clone()),
            }),
        ));
    }
}
fn frame_events(source: &SpriteAnimation, state: &SpriteAnimationState) -> Vec<SpriteEvent> {
    let mut events = Vec::with_capacity(2);
    push_frame_events(
        source,
        &state.clip,
        state.position_ticks,
        state.cycles,
        &mut events,
    );
    events
}
fn emit_events(world: &mut EngineWorld, id: &str, events: Vec<SpriteEvent>) -> Result<(), String> {
    for (kind, message, occurrence) in events {
        if let Some(occurrence) = occurrence {
            behavior_animation::record(world, id, AnimationProducer::Sprite, occurrence)?;
        }
        world.emit(kind, id, None, &message);
    }
    Ok(())
}
/// Resume the retained clock. A completed nonloop stays complete until restarted.
pub fn sprite_play(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (source, mut state) = current(world, id)?;
    let clip = &source.clips[&state.clip];
    state.playing = clip.looped || state.position_ticks < clip.duration_ticks();
    world.insert(id, state)
}
pub fn sprite_pause(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (_, mut state) = current(world, id)?;
    state.playing = false;
    world.insert(id, state)
}
/// Begin the selected clip again. Explicit restart also adopts a changed source;
/// if its previous clip was removed, the source's initial clip is selected.
pub fn sprite_restart(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = world
        .get::<SpriteAnimation>(id)
        .ok_or("Entity has no sprite animation")?;
    validate_sprite_animation(source)?;
    let mut state = initial(source)?;
    if let Some(previous) = world.get::<SpriteAnimationState>(id) {
        if source.clips.contains_key(&previous.clip) {
            state.clip = previous.clip.clone();
        }
        state.flip_x = previous.flip_x;
        state.flip_y = previous.flip_y;
    }
    state.playing = true;
    let events = frame_events(source, &state);
    behavior_animation::observations::adopt_sprite_source(world, id)?;
    emit_events(world, id, events)?;
    world.insert(id, state)
}
/// Switch clips at position zero. An unchanged clip is a no-op unless restart is
/// true, so game locomotion decisions may call this every tick without freezing it.
pub fn sprite_set_clip(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    restart: bool,
) -> Result<(), String> {
    if let Some(view) = world.entity_view(id)
        && let (Some(source), Some(existing)) = (
            view.get::<SpriteAnimation>(),
            view.get::<SpriteAnimationState>(),
        )
    {
        validation::with_cached_source_hash(source, |hash| {
            validation::validate_pair_hash(source, existing, hash)
        })?;
        if !source.clips.contains_key(clip) {
            return Err(format!("Unknown sprite clip {clip}"));
        }
        if existing.clip == clip && !restart {
            return Ok(());
        }
        let mut state = existing.clone();
        state.clip = clip.into();
        state.position_ticks = 0;
        state.cycles = 0;
        state.playing = true;
        let events = frame_events(source, &state);
        emit_events(world, id, events)?;
        return world.insert(id, state);
    }
    let (source, mut state) = current(world, id)?;
    if !source.clips.contains_key(clip) {
        return Err(format!("Unknown sprite clip {clip}"));
    }
    if state.clip == clip && !restart {
        return Ok(());
    }
    state.clip = clip.into();
    state.position_ticks = 0;
    state.cycles = 0;
    state.playing = true;
    let events = frame_events(source, &state);
    emit_events(world, id, events)?;
    world.insert(id, state)
}
/// Seek samples directly, emits no crossed markers and retains cycles/playing.
/// Seeking a nonloop to its duration completes and pauses it.
pub fn sprite_seek(world: &mut EngineWorld, id: &str, position_ticks: u32) -> Result<(), String> {
    let (source, mut state) = current(world, id)?;
    let clip = &source.clips[&state.clip];
    let duration = clip.duration_ticks();
    if position_ticks > duration || (clip.looped && position_ticks == duration) {
        return Err("Seek position is outside the selected clip".into());
    }
    state.position_ticks = position_ticks;
    if position_ticks == duration {
        state.playing = false;
    }
    world.insert(id, state)
}
/// Flip atlas sampling within the retained geometric bounds; pivots and physics
/// transforms do not move, and playback does not restart.
pub fn sprite_set_flips(
    world: &mut EngineWorld,
    id: &str,
    flip_x: bool,
    flip_y: bool,
) -> Result<(), String> {
    let (_, mut state) = current(world, id)?;
    state.flip_x = flip_x;
    state.flip_y = flip_y;
    world.insert(id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld, _context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<SpriteAnimation>() {
        return Ok(());
    }
    let mut source_memo = validation::SourceMemo::default();
    for id in world.query::<SpriteAnimation>() {
        behavior_animation::ensure_stream(world, &id, AnimationProducer::Sprite)?;
        if world.get::<SpriteAnimationState>(&id).is_none() {
            let source = world.get::<SpriteAnimation>(&id).unwrap();
            let state = initial_with_hash(source, source_memo.hash(source)?);
            // Initial frame markers fire once at fresh admission. Restore never
            // runs startup, and pure presentation never emits events.
            let events = frame_events(source, &state);
            emit_events(world, &id, events)?;
            world.insert(&id, state)?;
        }
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<SpriteAnimation>() {
        return Ok(());
    }
    let needs_init = world.iter_views_with::<SpriteAnimation>().any(|(view, _)| {
        view.get::<SpriteAnimationState>().is_none()
            || view
                .get::<behavior_animation::AnimationObservations>()
                .is_none_or(|obs| !obs.streams.contains_key(&AnimationProducer::Sprite))
    });
    if needs_init {
        initialize(world, context)?;
    }
    let mut source_memo = validation::SourceMemo::default();
    for id in world.query::<SpriteAnimation>() {
        behavior_animation::begin_frame(world, &id, AnimationProducer::Sprite)?;
        let (next_position_ticks, next_cycles, next_playing, events) = {
            let view = world.entity_view(&id).unwrap();
            let source = view.get::<SpriteAnimation>().unwrap();
            let state = view.get::<SpriteAnimationState>().unwrap();
            validation::validate_pair_hash(source, state, source_memo.hash(source)?)?;
            if !state.playing || !view.is_active() {
                continue;
            }
            let clip = &source.clips[&state.clip];
            let previous = step_at(clip, state.position_ticks);
            let mut next_position_ticks = state.position_ticks + 1;
            let mut next_cycles = state.cycles;
            let mut next_playing = state.playing;
            let duration = clip.duration_ticks();
            let mut events = Vec::new();
            let mut wrapped = false;
            if next_position_ticks == duration {
                if clip.looped {
                    next_position_ticks = 0;
                    next_cycles = next_cycles
                        .checked_add(1)
                        .filter(|value| *value <= engine_core::MAX_TICK)
                        .ok_or("Sprite cycle bound reached")?;
                    wrapped = true;
                    events.push((
                        "sprite.loop",
                        state.clip.clone(),
                        Some(AnimationOccurrence {
                            clip: state.clip.clone(),
                            kind: AnimationOccurrenceKind::Looped,
                            marker: None,
                        }),
                    ));
                } else {
                    next_playing = false;
                    events.push((
                        "sprite.finished",
                        state.clip.clone(),
                        Some(AnimationOccurrence {
                            clip: state.clip.clone(),
                            kind: AnimationOccurrenceKind::Finished,
                            marker: None,
                        }),
                    ));
                }
            }
            if wrapped || step_at(clip, next_position_ticks) != previous {
                push_frame_events(
                    source,
                    &state.clip,
                    next_position_ticks,
                    next_cycles,
                    &mut events,
                );
            }
            (next_position_ticks, next_cycles, next_playing, events)
        };
        if !events.is_empty() {
            emit_events(world, &id, events)?;
        }
        let state = world.get_mut::<SpriteAnimationState>(&id).unwrap();
        state.position_ticks = next_position_ticks;
        state.cycles = next_cycles;
        state.playing = next_playing;
    }
    Ok(())
}
pub(super) fn project(world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    if !world.has_component_type::<SpriteAnimation>() {
        return Ok(());
    }
    let mut source_memo = validation::SourceMemo::default();
    for entity in entities {
        let Some(view) = world.entity_view(&entity.id) else {
            continue;
        };
        let Some(source) = view.get::<SpriteAnimation>() else {
            continue;
        };
        let hash = source_memo.hash(source)?;
        let initial_state;
        let state = match view.get::<SpriteAnimationState>() {
            Some(state) => state,
            None => {
                initial_state = initial_with_hash(source, hash);
                &initial_state
            }
        };
        validation::validate_pair_hash(source, state, hash)?;
        let clip = &source.clips[&state.clip];
        let frame = &source.frames[&clip.frames[step_at(clip, state.position_ticks)].frame];
        let sprite = entity
            .sprite
            .as_mut()
            .ok_or("Animated entity has no sprite presentation")?;
        sprite.uv_rect = frame.uv_rect;
        sprite.anchor = frame.pivot;
        if let Some(size) = frame.size {
            sprite.size = size;
        }
        sprite.flip_x ^= frame.flip_x ^ state.flip_x;
        sprite.flip_y ^= frame.flip_y ^ state.flip_y;
    }
    Ok(())
}
