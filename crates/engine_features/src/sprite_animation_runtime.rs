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
    validate_sprite_animation(source)?;
    Ok(initial_with_hash(
        source,
        &sprite_animation_source_hash(source)?,
    ))
}
fn current<'a>(
    world: &'a EngineWorld,
    id: &str,
) -> Result<(&'a SpriteAnimation, SpriteAnimationState), String> {
    let source = world
        .get::<SpriteAnimation>(id)
        .ok_or("Entity has no sprite animation")?;
    validate_sprite_animation(source)?;
    let state = world
        .get::<SpriteAnimationState>(id)
        .cloned()
        .map(Ok)
        .unwrap_or_else(|| initial(source))?;
    validation::validate_pair(source, &state)?;
    Ok((source, state))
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
    validate_sprite_animation(source)?;
    validation::validate_pair(source, state)?;
    let clip = &source.clips[&state.clip];
    let name = &clip.frames[step_at(clip, state.position_ticks)].frame;
    Ok((name, &source.frames[name]))
}
type SpriteEvent = (&'static str, String, Option<AnimationOccurrence>);
fn frame_events(source: &SpriteAnimation, state: &SpriteAnimationState) -> Vec<SpriteEvent> {
    let clip = &source.clips[&state.clip];
    let index = step_at(clip, state.position_ticks);
    let step = &clip.frames[index];
    let mut events = vec![(
        "sprite.frame",
        json!({"clip":state.clip,"frame":step.frame,"step":index,"cycle":state.cycles}).to_string(),
        None,
    )];
    if let Some(marker) = &step.marker {
        events.push(("sprite.marker",json!({"clip":state.clip,"frame":step.frame,"marker":marker,"step":index,"cycle":state.cycles}).to_string(),Some(AnimationOccurrence { clip:state.clip.clone(), kind:AnimationOccurrenceKind::Marker, marker:Some(marker.clone()) })));
    }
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
    initialize(world, context)?;
    let mut source_memo = validation::SourceMemo::default();
    for id in world.query::<SpriteAnimation>() {
        behavior_animation::begin_frame(world, &id, AnimationProducer::Sprite)?;
        let source = world.get::<SpriteAnimation>(&id).unwrap();
        let mut state = world.get::<SpriteAnimationState>(&id).unwrap().clone();
        validation::validate_pair_hash(source, &state, source_memo.hash(source)?)?;
        if !state.playing || !world.is_entity_active(&id) {
            continue;
        }
        let clip = &source.clips[&state.clip];
        let previous = step_at(clip, state.position_ticks);
        state.position_ticks += 1;
        let duration = clip.duration_ticks();
        let mut events = Vec::new();
        let mut wrapped = false;
        if state.position_ticks == duration {
            if clip.looped {
                state.position_ticks = 0;
                state.cycles = state
                    .cycles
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
                state.playing = false;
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
        if wrapped || step_at(clip, state.position_ticks) != previous {
            events.extend(frame_events(source, &state));
        }
        emit_events(world, &id, events)?;
        world.insert(&id, state)?;
    }
    Ok(())
}
pub(super) fn project(world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    let mut source_memo = validation::SourceMemo::default();
    for entity in entities {
        let Some(source) = world.get::<SpriteAnimation>(&entity.id) else {
            continue;
        };
        let hash = source_memo.hash(source)?;
        let initial_state;
        let state = match world.get::<SpriteAnimationState>(&entity.id) {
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
