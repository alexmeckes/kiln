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

/// Entity-free sampled frame from an authored [`SpriteAnimation`] clip.
/// Intended for high-count `SpriteBatches2d` instances that reuse authored clips
/// without per-entity ECS playback state or per-call source hashing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteFlipbookSample<'a> {
    pub frame: &'a str,
    pub step: usize,
    pub uv_rect: [f32; 4],
    pub anchor: [f32; 2],
    pub size: Option<[f32; 2]>,
    pub flip_x: bool,
    pub flip_y: bool,
    pub position_ticks: u32,
    pub cycles: u64,
    pub finished: bool,
}

impl SpriteFlipbookSample<'_> {
    /// Apply this sampled frame onto a [`engine_core::SpriteInstance2d`], combining
    /// frame flips with caller-owned flip flags (matching entity `SpriteAnimation`).
    pub fn apply_to_instance(
        &self,
        flip_x: bool,
        flip_y: bool,
        instance: &mut engine_core::SpriteInstance2d,
    ) {
        instance.uv_rect = self.uv_rect;
        instance.anchor = self.anchor;
        if let Some(size) = self.size {
            instance.size = size;
        }
        instance.flip_x = self.flip_x ^ flip_x;
        instance.flip_y = self.flip_y ^ flip_y;
    }
}

/// Pure, zero-hash clip sampling for entity-free batched sprites.
/// Loops `elapsed_ticks` when `clip.looped` is true; otherwise clamps to the last
/// frame and reports `finished = true` once `elapsed_ticks >= duration_ticks`.
pub fn sample_sprite_clip_at<'a>(
    source: &'a SpriteAnimation,
    clip_name: &str,
    elapsed_ticks: u64,
) -> Result<SpriteFlipbookSample<'a>, String> {
    let clip = source
        .clips
        .get(clip_name)
        .ok_or_else(|| format!("Unknown sprite animation clip {clip_name}"))?;
    let duration = u64::from(clip.duration_ticks());
    if clip.frames.is_empty() || duration == 0 {
        return Err(format!(
            "Sprite animation clip {clip_name} has zero duration"
        ));
    }
    let (position_ticks, cycles, finished) = if clip.looped {
        (
            (elapsed_ticks % duration) as u32,
            elapsed_ticks / duration,
            false,
        )
    } else if elapsed_ticks >= duration {
        ((duration - 1) as u32, 0, true)
    } else {
        (elapsed_ticks as u32, 0, false)
    };
    let step = step_at(clip, position_ticks);
    let frame_name = clip.frames[step].frame.as_str();
    let frame = source.frames.get(frame_name).ok_or_else(|| {
        format!("Sprite animation clip {clip_name} references unknown frame {frame_name}")
    })?;
    Ok(SpriteFlipbookSample {
        frame: frame_name,
        step,
        uv_rect: frame.uv_rect,
        anchor: frame.pivot,
        size: frame.size,
        flip_x: frame.flip_x,
        flip_y: frame.flip_y,
        position_ticks,
        cycles,
        finished,
    })
}

#[derive(Clone, Debug)]
struct FlipbookFrame {
    name: String,
    uv_rect: [f32; 4],
    anchor: [f32; 2],
    size: Option<[f32; 2]>,
    flip_x: bool,
    flip_y: bool,
}

#[derive(Clone, Debug)]
struct FlipbookClip {
    name: String,
    looped: bool,
    duration_ticks: u32,
    step_ends: Vec<u32>,
    step_frames: Vec<usize>,
}

/// Pre-validated, pre-indexed flipbook derived once from a [`SpriteAnimation`] for
/// O(log steps), zero-hash, zero-allocation sampling across thousands of batched sprites.
#[derive(Clone, Debug)]
pub struct SpriteFlipbook {
    frames: Vec<FlipbookFrame>,
    clips: Vec<FlipbookClip>,
}

impl SpriteFlipbook {
    /// Validate and compile a [`SpriteAnimation`] into an indexed flipbook.
    pub fn from_animation(source: &SpriteAnimation) -> Result<Self, String> {
        validation::validate_sprite_animation(source)?;
        let mut frames = Vec::with_capacity(source.frames.len());
        let mut frame_indices = std::collections::BTreeMap::new();
        for (name, frame) in &source.frames {
            frame_indices.insert(name.as_str(), frames.len());
            frames.push(FlipbookFrame {
                name: name.clone(),
                uv_rect: frame.uv_rect,
                anchor: frame.pivot,
                size: frame.size,
                flip_x: frame.flip_x,
                flip_y: frame.flip_y,
            });
        }
        let mut clips = Vec::with_capacity(source.clips.len());
        for (name, clip) in &source.clips {
            let mut end = 0_u32;
            let mut step_ends = Vec::with_capacity(clip.frames.len());
            let mut step_frames = Vec::with_capacity(clip.frames.len());
            for step in &clip.frames {
                end += step.duration_ticks;
                step_ends.push(end);
                step_frames.push(frame_indices[step.frame.as_str()]);
            }
            clips.push(FlipbookClip {
                name: name.clone(),
                looped: clip.looped,
                duration_ticks: end,
                step_ends,
                step_frames,
            });
        }
        Ok(Self { frames, clips })
    }

    /// Look up a stable clip index (alphabetical by clip name) for hot loops.
    pub fn clip_index(&self, clip_name: &str) -> Option<usize> {
        self.clips
            .binary_search_by(|clip| clip.name.as_str().cmp(clip_name))
            .ok()
    }

    /// Sample a clip by pre-resolved index at `elapsed_ticks`.
    pub fn sample_clip(
        &self,
        clip_index: usize,
        elapsed_ticks: u64,
    ) -> Option<SpriteFlipbookSample<'_>> {
        let clip = self.clips.get(clip_index)?;
        let duration = u64::from(clip.duration_ticks);
        let (position_ticks, cycles, finished) = if clip.looped {
            (
                (elapsed_ticks % duration) as u32,
                elapsed_ticks / duration,
                false,
            )
        } else if elapsed_ticks >= duration {
            ((duration - 1) as u32, 0, true)
        } else {
            (elapsed_ticks as u32, 0, false)
        };
        let step = clip
            .step_ends
            .partition_point(|&end| position_ticks >= end)
            .min(clip.step_frames.len() - 1);
        let frame = &self.frames[clip.step_frames[step]];
        Some(SpriteFlipbookSample {
            frame: frame.name.as_str(),
            step,
            uv_rect: frame.uv_rect,
            anchor: frame.anchor,
            size: frame.size,
            flip_x: frame.flip_x,
            flip_y: frame.flip_y,
            position_ticks,
            cycles,
            finished,
        })
    }

    /// Sample a clip by name at `elapsed_ticks`.
    pub fn sample(
        &self,
        clip_name: &str,
        elapsed_ticks: u64,
    ) -> Result<SpriteFlipbookSample<'_>, String> {
        let index = self
            .clip_index(clip_name)
            .ok_or_else(|| format!("Unknown sprite animation clip {clip_name}"))?;
        self.sample_clip(index, elapsed_ticks)
            .ok_or_else(|| format!("Unknown sprite animation clip {clip_name}"))
    }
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
fn push_frame_events_for_step(
    clip_name: &str,
    clip: &SpriteAnimationClip,
    index: usize,
    cycles: u64,
    events: &mut Vec<SpriteEvent>,
) {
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
fn push_frame_events(
    source: &SpriteAnimation,
    clip_name: &str,
    position_ticks: u32,
    cycles: u64,
    events: &mut Vec<SpriteEvent>,
) {
    let clip = &source.clips[clip_name];
    let index = step_at(clip, position_ticks);
    push_frame_events_for_step(clip_name, clip, index, cycles, events);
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
fn emit_events_slice(
    world: &mut EngineWorld,
    id: &str,
    events: &mut Vec<SpriteEvent>,
) -> Result<(), String> {
    for (kind, message, occurrence) in events.drain(..) {
        if let Some(occurrence) = occurrence {
            behavior_animation::record(world, id, AnimationProducer::Sprite, occurrence)?;
        }
        world.emit(kind, id, None, &message);
    }
    Ok(())
}

#[derive(Default)]
struct SpriteAnimScratch {
    ids: Vec<String>,
    events: Vec<SpriteEvent>,
}

impl SpriteAnimScratch {
    fn reset_and_cap(&mut self) {
        self.events.clear();
        if self.events.capacity() > 32 {
            self.events.shrink_to_fit();
        }
        if self.ids.len() > MAX_ANIMATED_SPRITES {
            self.ids.truncate(MAX_ANIMATED_SPRITES);
        }
        if self.ids.capacity() > MAX_ANIMATED_SPRITES {
            self.ids.shrink_to_fit();
        }
        for id in &mut self.ids {
            if id.capacity() > 64 {
                id.clear();
                id.shrink_to_fit();
            }
        }
    }
}

thread_local! {
    static SPRITE_ANIM_SCRATCH: std::cell::RefCell<SpriteAnimScratch> =
        std::cell::RefCell::new(SpriteAnimScratch::default());
}

fn with_sprite_anim_scratch<R>(f: impl FnOnce(&mut SpriteAnimScratch) -> R) -> R {
    let mut scratch = SPRITE_ANIM_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = SPRITE_ANIM_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
pub(crate) fn sprite_anim_scratch_caps() -> (usize, usize) {
    SPRITE_ANIM_SCRATCH.with(|cell| {
        let s = cell.borrow();
        (s.ids.capacity(), s.events.capacity())
    })
}

fn emit_events(
    world: &mut EngineWorld,
    id: &str,
    mut events: Vec<SpriteEvent>,
) -> Result<(), String> {
    emit_events_slice(world, id, &mut events)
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
    crate::animation_observations::adopt_sprite_source(world, id)?;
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
        let mut events = Vec::with_capacity(2);
        push_frame_events(source, clip, 0, 0, &mut events);
        emit_events(world, id, events)?;
        let state = world.get_mut::<SpriteAnimationState>(id).unwrap();
        state.clip.clear();
        state.clip.push_str(clip);
        state.position_ticks = 0;
        state.cycles = 0;
        state.playing = true;
        return Ok(());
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
    if let Some(view) = world.entity_view(id)
        && let (Some(source), Some(existing)) = (
            view.get::<SpriteAnimation>(),
            view.get::<SpriteAnimationState>(),
        )
    {
        validation::with_cached_source_hash(source, |hash| {
            validation::validate_pair_hash(source, existing, hash)
        })?;
        if existing.flip_x == flip_x && existing.flip_y == flip_y {
            return Ok(());
        }
        let state = world.get_mut::<SpriteAnimationState>(id).unwrap();
        state.flip_x = flip_x;
        state.flip_y = flip_y;
        return Ok(());
    }
    let (_, mut state) = current(world, id)?;
    state.flip_x = flip_x;
    state.flip_y = flip_y;
    world.insert(id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld, _context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<SpriteAnimation>() {
        return Ok(());
    }
    with_sprite_anim_scratch(|scratch| {
        world.query_into::<SpriteAnimation>(&mut scratch.ids);
        let mut source_memo = validation::SourceMemo::default();
        for idx in 0..scratch.ids.len() {
            let id = scratch.ids[idx].as_str();
            behavior_animation::ensure_stream(world, id, AnimationProducer::Sprite)?;
            if world.get::<SpriteAnimationState>(id).is_none() {
                let source = world.get::<SpriteAnimation>(id).unwrap();
                let state = initial_with_hash(source, source_memo.hash(source)?);
                // Initial frame markers fire once at fresh admission. Restore never
                // runs startup, and pure presentation never emits events.
                scratch.events.clear();
                push_frame_events(
                    source,
                    &state.clip,
                    state.position_ticks,
                    state.cycles,
                    &mut scratch.events,
                );
                emit_events_slice(world, id, &mut scratch.events)?;
                world.insert(id, state)?;
            }
        }
        Ok(())
    })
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
    with_sprite_anim_scratch(|scratch| {
        world.query_into::<SpriteAnimation>(&mut scratch.ids);
        let mut source_memo = validation::SourceMemo::default();
        for idx in 0..scratch.ids.len() {
            let id = scratch.ids[idx].as_str();
            behavior_animation::begin_frame(world, id, AnimationProducer::Sprite)?;
            scratch.events.clear();
            let (next_position_ticks, next_cycles, next_playing) = {
                let view = world.entity_view(id).unwrap();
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
                let mut wrapped = false;
                if next_position_ticks == duration {
                    if clip.looped {
                        next_position_ticks = 0;
                        next_cycles = next_cycles
                            .checked_add(1)
                            .filter(|value| *value <= engine_core::MAX_TICK)
                            .ok_or("Sprite cycle bound reached")?;
                        wrapped = true;
                        scratch.events.push((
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
                        scratch.events.push((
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
                let next_step = step_at(clip, next_position_ticks);
                if wrapped || next_step != previous {
                    push_frame_events_for_step(
                        &state.clip,
                        clip,
                        next_step,
                        next_cycles,
                        &mut scratch.events,
                    );
                }
                (next_position_ticks, next_cycles, next_playing)
            };
            if !scratch.events.is_empty() {
                emit_events_slice(world, id, &mut scratch.events)?;
            }
            let state = world.get_mut::<SpriteAnimationState>(id).unwrap();
            state.position_ticks = next_position_ticks;
            state.cycles = next_cycles;
            state.playing = next_playing;
        }
        Ok(())
    })
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<SpriteAnimation>() {
        return Ok(());
    }
    let tick = world.tick();
    let mut source_memo = validation::SourceMemo::default();
    let mut needs_init = false;
    for (id, _) in world.iter::<SpriteAnimation>()? {
        if world.get::<SpriteAnimationState>(id)?.is_none()
            || world
                .get::<behavior_animation::AnimationObservations>(id)?
                .is_none_or(|obs| !obs.streams.contains_key(&AnimationProducer::Sprite))
        {
            needs_init = true;
            break;
        }
    }

    let mut obs_updates: std::collections::BTreeMap<
        String,
        behavior_animation::AnimationObservations,
    > = std::collections::BTreeMap::new();
    let mut init_states: std::collections::BTreeMap<String, SpriteAnimationState> =
        std::collections::BTreeMap::new();
    let mut events: Vec<SpriteEvent> = Vec::with_capacity(4);

    if needs_init {
        for (id, source) in world.iter::<SpriteAnimation>()? {
            let existing_state = world.get::<SpriteAnimationState>(id)?;
            let existing_obs = world.get::<behavior_animation::AnimationObservations>(id)?;
            let has_stream = existing_obs
                .is_some_and(|obs| obs.streams.contains_key(&AnimationProducer::Sprite));
            if !has_stream {
                let hash = match existing_state {
                    Some(state) => state.source_hash.as_str(),
                    None => source_memo.hash(source)?,
                };
                let mut obs = existing_obs.cloned().unwrap_or_default();
                if behavior_animation::begin_frame_in_place(
                    &mut obs,
                    AnimationProducer::Sprite,
                    tick,
                    hash,
                ) {
                    obs_updates.insert(id.to_owned(), obs);
                }
            }
            if existing_state.is_none() {
                let hash = source_memo.hash(source)?;
                let state = initial_with_hash(source, hash);
                events.clear();
                push_frame_events(
                    source,
                    &state.clip,
                    state.position_ticks,
                    state.cycles,
                    &mut events,
                );
                if !events.is_empty() {
                    let obs = obs_updates
                        .entry(id.to_owned())
                        .or_insert_with(|| existing_obs.cloned().unwrap_or_default());
                    for (kind, message, occurrence) in events.drain(..) {
                        if let Some(occurrence) = occurrence {
                            behavior_animation::record_in_place(
                                obs,
                                AnimationProducer::Sprite,
                                tick,
                                &state.source_hash,
                                occurrence,
                            )?;
                        }
                        out.emit(kind, id, None, message);
                    }
                }
                init_states.insert(id.to_owned(), state);
            }
        }
    }

    let mut state_updates: Vec<(String, SpriteAnimationState)> = Vec::new();
    for (id, source) in world.iter::<SpriteAnimation>()? {
        let hash = source_memo.hash(source)?;
        let existing_obs = world.get::<behavior_animation::AnimationObservations>(id)?;
        let current_obs_has_tick = obs_updates
            .get(id)
            .or(existing_obs)
            .and_then(|obs| obs.streams.get(&AnimationProducer::Sprite))
            .is_some_and(|stream| stream.frames.last().is_some_and(|f| f.tick == tick));
        if !current_obs_has_tick {
            let obs = obs_updates
                .entry(id.to_owned())
                .or_insert_with(|| existing_obs.cloned().unwrap_or_default());
            behavior_animation::begin_frame_in_place(obs, AnimationProducer::Sprite, tick, hash);
        }

        let init_state = init_states.remove(id);
        let state_ref = match init_state.as_ref() {
            Some(state) => state,
            None => world.get::<SpriteAnimationState>(id)?.unwrap(),
        };
        validation::validate_pair_hash(source, state_ref, hash)?;
        if !state_ref.playing || !world.is_entity_active(id)? {
            if let Some(state) = init_state {
                state_updates.push((id.to_owned(), state));
            }
            continue;
        }

        events.clear();
        let clip = &source.clips[&state_ref.clip];
        let previous = step_at(clip, state_ref.position_ticks);
        let mut next_position_ticks = state_ref.position_ticks + 1;
        let mut next_cycles = state_ref.cycles;
        let mut next_playing = state_ref.playing;
        let duration = clip.duration_ticks();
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
                    state_ref.clip.clone(),
                    Some(AnimationOccurrence {
                        clip: state_ref.clip.clone(),
                        kind: AnimationOccurrenceKind::Looped,
                        marker: None,
                    }),
                ));
            } else {
                next_playing = false;
                events.push((
                    "sprite.finished",
                    state_ref.clip.clone(),
                    Some(AnimationOccurrence {
                        clip: state_ref.clip.clone(),
                        kind: AnimationOccurrenceKind::Finished,
                        marker: None,
                    }),
                ));
            }
        }
        let next_step = step_at(clip, next_position_ticks);
        if wrapped || next_step != previous {
            push_frame_events_for_step(&state_ref.clip, clip, next_step, next_cycles, &mut events);
        }
        if !events.is_empty() {
            let obs = obs_updates
                .entry(id.to_owned())
                .or_insert_with(|| existing_obs.cloned().unwrap_or_default());
            for (kind, message, occurrence) in events.drain(..) {
                if let Some(occurrence) = occurrence {
                    behavior_animation::record_in_place(
                        obs,
                        AnimationProducer::Sprite,
                        tick,
                        hash,
                        occurrence,
                    )?;
                }
                out.emit(kind, id, None, message);
            }
        }
        let mut next_state = match init_state {
            Some(state) => state,
            None => world.get::<SpriteAnimationState>(id)?.unwrap().clone(),
        };
        next_state.position_ticks = next_position_ticks;
        next_state.cycles = next_cycles;
        next_state.playing = next_playing;
        state_updates.push((id.to_owned(), next_state));
    }

    if !obs_updates.is_empty() {
        out.set_components(obs_updates.into_iter().collect())?;
    }
    if !state_updates.is_empty() {
        out.set_components(state_updates)?;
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

#[cfg(test)]
mod flipbook_tests {
    use super::*;

    fn sample_animation() -> SpriteAnimation {
        serde_json::from_value(serde_json::json!({
            "frames": {
                "a": {"uv_rect": [0.0, 0.0, 0.5, 1.0], "pivot": [0.5, 0.25], "size": [2.0, 3.0], "flip_x": false, "flip_y": false},
                "b": {"uv_rect": [0.5, 0.0, 1.0, 1.0], "pivot": [0.25, 0.75], "flip_x": true, "flip_y": false}
            },
            "clips": {
                "loop_walk": {"looped": true, "frames": [{"frame": "a", "duration_ticks": 3}, {"frame": "b", "duration_ticks": 2}]},
                "once_hit": {"looped": false, "frames": [{"frame": "a", "duration_ticks": 2}, {"frame": "b", "duration_ticks": 3}]}
            },
            "initial_clip": "loop_walk",
            "autoplay": true
        }))
        .unwrap()
    }

    #[test]
    fn flipbook_and_stateless_sampler_match_sprite_frame_and_handle_loop_clamp() {
        let animation = sample_animation();
        let flipbook = SpriteFlipbook::from_animation(&animation).unwrap();
        let walk_idx = flipbook.clip_index("loop_walk").unwrap();
        let hit_idx = flipbook.clip_index("once_hit").unwrap();
        let hash = validation::sprite_animation_source_hash(&animation).unwrap();

        for tick in 0..14_u64 {
            let direct = sample_sprite_clip_at(&animation, "loop_walk", tick).unwrap();
            let compiled = flipbook.sample_clip(walk_idx, tick).unwrap();
            assert_eq!(direct, compiled);
            assert_eq!(compiled.cycles, tick / 5);
            assert!(!compiled.finished);

            let state = SpriteAnimationState {
                source_hash: hash.clone(),
                clip: "loop_walk".into(),
                position_ticks: compiled.position_ticks,
                cycles: compiled.cycles,
                playing: true,
                flip_x: false,
                flip_y: false,
            };
            let (expected_name, expected_frame) = sprite_frame(&animation, &state).unwrap();
            assert_eq!(compiled.frame, expected_name);
            assert_eq!(compiled.uv_rect, expected_frame.uv_rect);
            assert_eq!(compiled.anchor, expected_frame.pivot);
            assert_eq!(compiled.size, expected_frame.size);
            assert_eq!(compiled.flip_x, expected_frame.flip_x);
            assert_eq!(compiled.flip_y, expected_frame.flip_y);
        }

        // Non-looping clip clamps to final frame and reports finished = true at duration (5).
        let mid = flipbook.sample("once_hit", 1).unwrap();
        assert_eq!(mid.frame, "a");
        assert!(!mid.finished);
        let done = flipbook.sample_clip(hit_idx, 5).unwrap();
        assert_eq!(done.frame, "b");
        assert_eq!(done.position_ticks, 4);
        assert!(done.finished);
        let past = sample_sprite_clip_at(&animation, "once_hit", 999).unwrap();
        assert_eq!(past, done);

        // apply_to_instance updates UV, anchor, size, and XORs flip flags cleanly.
        let mut instance = engine_core::SpriteInstance2d::default();
        done.apply_to_instance(true, true, &mut instance);
        assert_eq!(instance.uv_rect, [0.5, 0.0, 1.0, 1.0]);
        assert_eq!(instance.anchor, [0.25, 0.75]);
        // frame "b" has flip_x = true, caller passes true => XOR => false; flip_y = false ^ true => true.
        assert!(!instance.flip_x);
        assert!(instance.flip_y);
    }

    #[test]
    fn wave50_sprite_set_flips_noop_and_scratch_stability() {
        const ENT_A: &str = "e9510000-0000-4000-8000-000000000001";
        const ENT_B: &str = "e9510000-0000-4000-8000-000000000002";

        let anim = serde_json::to_value(sample_animation()).unwrap();
        let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "e9510000-0000-4000-8000-000000000000",
            "label": "Wave50 Sprite Anim",
            "entities": {
                ENT_A: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.sprite@1": {
                            "texture": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                            "size": [1.0, 1.0],
                            "tint": [1.0, 1.0, 1.0, 1.0]
                        },
                        SPRITE_ANIMATION: anim.clone()
                    }
                },
                ENT_B: {
                    "label": "Mob",
                    "parent": null,
                    "components": {
                        engine_model::TRANSFORM: {
                            "translation": [2.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.sprite@1": {
                            "texture": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                            "size": [1.0, 1.0],
                            "tint": [1.0, 1.0, 1.0, 1.0]
                        },
                        SPRITE_ANIMATION: anim
                    }
                }
            }
        }))
        .unwrap();

        let run_once = || -> (String, SpriteAnimationState) {
            let mut builder = engine_core::EngineBuilder::new();
            crate::animation_observations::register(&mut builder).unwrap();
            crate::sprite_animation::register(&mut builder).unwrap();
            builder
                .add_startup_system(
                    engine_core::SystemDescriptor::new("sprite.init"),
                    crate::sprite_animation::initialize,
                )
                .unwrap();
            builder
                .add_system(
                    engine_core::SystemDescriptor::new("features.sprite_animation"),
                    crate::sprite_animation::update,
                )
                .unwrap();
            builder
                .add_system(
                    engine_core::SystemDescriptor::new("wave50.flip")
                        .writes(SPRITE_ANIMATION_STATE),
                    |world, ctx| {
                        // Alternate no-op and real flip updates to exercise both fast paths.
                        let flip_x = (ctx.tick / 3) % 2 == 1;
                        sprite_set_flips(world, ENT_A, flip_x, false)?;
                        sprite_set_flips(world, ENT_B, false, false)?;
                        Ok(())
                    },
                )
                .unwrap();
            let mut engine = builder.build(scene.clone(), 1).unwrap();
            engine
                .advance(4, engine_core::InputState::default())
                .unwrap();
            let caps_warm = sprite_anim_scratch_caps();
            engine
                .advance(12, engine_core::InputState::default())
                .unwrap();
            let caps_steady = sprite_anim_scratch_caps();
            assert_eq!(caps_steady, caps_warm);
            let st = engine
                .world()
                .get::<SpriteAnimationState>(ENT_A)
                .unwrap()
                .clone();
            (engine.state_hash().unwrap(), st)
        };

        let (h1, st1) = run_once();
        let (h2, st2) = run_once();
        assert_eq!(h1, h2);
        assert_eq!(st1, st2);
        assert!(st1.flip_x);
        assert!(!st1.flip_y);
    }
}
