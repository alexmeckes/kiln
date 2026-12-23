use crate::{AnimationController, AnimationControllerEventKind, Rig, SpriteAnimation};
use engine_core::{Component, EngineBuilder, EngineWorld, EntityHandle, MAX_TICK};
use engine_model::{Diagnostic, ValidationContext};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const ANIMATION_OBSERVATIONS: &str = "engine.animation_observations@1";
/// A frame reports occurrence presence, not multiplicity. Distinct entries are
/// never silently dropped; exceeding this bound fails the producing system.
pub const MAX_ANIMATION_OCCURRENCES: usize = 256;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AnimationProducer {
    Sprite,
    Rig,
    Controller,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AnimationOccurrenceKind {
    Marker,
    Looped,
    Finished,
}
impl From<AnimationControllerEventKind> for AnimationOccurrenceKind {
    fn from(value: AnimationControllerEventKind) -> Self {
        match value {
            AnimationControllerEventKind::Marker => Self::Marker,
            AnimationControllerEventKind::Looped => Self::Looped,
            AnimationControllerEventKind::Finished => Self::Finished,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct AnimationOccurrence {
    pub clip: String,
    pub kind: AnimationOccurrenceKind,
    pub marker: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AnimationObservationFrame {
    pub tick: u64,
    pub occurrences: Vec<AnimationOccurrence>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AnimationObservationStream {
    pub source_hash: String,
    pub frames: Vec<AnimationObservationFrame>,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AnimationObservations {
    pub streams: BTreeMap<AnimationProducer, AnimationObservationStream>,
}
fn name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}
pub fn validate_animation_observations(value: &AnimationObservations) -> Result<(), String> {
    for stream in value.streams.values() {
        if !crate::asset_id(&stream.source_hash)
            || stream.frames.is_empty()
            || stream.frames.len() > 2
            || stream
                .frames
                .windows(2)
                .any(|frames| frames[0].tick.checked_add(1) != Some(frames[1].tick))
        {
            return Err(
                "Animation observations require a source hash and one or two ordered frames".into(),
            );
        }
        for frame in &stream.frames {
            if frame.tick > MAX_TICK
                || frame.occurrences.len() > MAX_ANIMATION_OCCURRENCES
                || frame
                    .occurrences
                    .windows(2)
                    .any(|events| events[0] >= events[1])
            {
                return Err(
                    "Animation observation frame exceeds its clock or occurrence bound".into(),
                );
            }
            for event in &frame.occurrences {
                if !name(&event.clip)
                    || (event.kind == AnimationOccurrenceKind::Marker) != event.marker.is_some()
                    || event.marker.as_ref().is_some_and(|marker| !name(marker))
                {
                    return Err(
                        "Animation occurrence requires a clip and marker only for marker events"
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}
fn source_hash_matches_view(
    view: &engine_core::EntityView<'_>,
    producer: AnimationProducer,
    expected: &str,
) -> Result<bool, String> {
    match producer {
        AnimationProducer::Sprite => {
            let source = view
                .get::<SpriteAnimation>()
                .ok_or("Sprite observations require sprite animation")?;
            if let Some(state) = view.get::<crate::SpriteAnimationState>() {
                Ok(state.source_hash == expected)
            } else {
                Ok(crate::sprite_animation_source_hash(source)? == expected)
            }
        }
        AnimationProducer::Rig => {
            if view.get::<crate::AnimationBlendGraph>().is_some()
                || view.get::<AnimationController>().is_some()
            {
                return Err("Rig observations conflict with graph/controller authority".into());
            }
            let hash = engine_core::canonical_hash(&(
                "rig-observations-v1",
                rig_event_source(view.get::<Rig>().ok_or("Rig observations require a rig")?),
            ))?;
            Ok(hash == expected)
        }
        AnimationProducer::Controller => {
            let hash = engine_core::canonical_hash(&(
                "controller-observations-v1",
                rig_event_source(
                    view.get::<Rig>()
                        .ok_or("Controller observations require a rig")?,
                ),
                view.get::<AnimationController>()
                    .ok_or("Controller observations require a controller")?,
            ))?;
            Ok(hash == expected)
        }
    }
}
fn source_hash(
    world: &EngineWorld,
    id: &str,
    producer: AnimationProducer,
) -> Result<String, String> {
    let view = world.entity_view(id);
    match producer {
        AnimationProducer::Sprite => {
            let source = view
                .and_then(|v| v.get::<SpriteAnimation>())
                .ok_or("Sprite observations require sprite animation")?;
            // Features validates sprite source/state before observation streams.
            // Reuse that verified identity rather than hashing every repeated atlas twice.
            view.and_then(|v| v.get::<crate::SpriteAnimationState>())
                .map(|state| Ok(state.source_hash.clone()))
                .unwrap_or_else(|| crate::sprite_animation_source_hash(source))
        }
        AnimationProducer::Rig => {
            if view.is_some_and(|v| {
                v.get::<crate::AnimationBlendGraph>().is_some()
                    || v.get::<AnimationController>().is_some()
            }) {
                return Err("Rig observations conflict with graph/controller authority".into());
            }
            engine_core::canonical_hash(&(
                "rig-observations-v1",
                rig_event_source(
                    view.and_then(|v| v.get::<Rig>())
                        .ok_or("Rig observations require a rig")?,
                ),
            ))
        }
        AnimationProducer::Controller => engine_core::canonical_hash(&(
            "controller-observations-v1",
            rig_event_source(
                view.and_then(|v| v.get::<Rig>())
                    .ok_or("Controller observations require a rig")?,
            ),
            view.and_then(|v| v.get::<AnimationController>())
                .ok_or("Controller observations require a controller")?,
        )),
    }
}

// Occurrence identity covers timing, markers and names; pose keyframes do not
// affect occurrence delivery and need not be rehashed for every actor each tick.
struct RigEventSource<'a>(&'a Rig);

impl Serialize for RigEventSource<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.clips.iter().map(|(name, clip)| {
            (
                name.as_str(),
                (clip.duration_ticks, clip.looped, clip.markers.as_slice()),
            )
        }))
    }
}

fn rig_event_source(rig: &Rig) -> RigEventSource<'_> {
    RigEventSource(rig)
}

pub(crate) fn source_hash_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    producer: AnimationProducer,
) -> Result<String, String> {
    match producer {
        AnimationProducer::Sprite => {
            let source = world
                .get::<SpriteAnimation>(id)?
                .ok_or("Sprite observations require sprite animation")?;
            world
                .get::<crate::SpriteAnimationState>(id)?
                .map(|state| Ok(state.source_hash.clone()))
                .unwrap_or_else(|| crate::sprite_animation_source_hash(source))
        }
        AnimationProducer::Rig => {
            if world.get::<crate::AnimationBlendGraph>(id)?.is_some()
                || world.get::<AnimationController>(id)?.is_some()
            {
                return Err("Rig observations conflict with graph/controller authority".into());
            }
            engine_core::canonical_hash(&(
                "rig-observations-v1",
                rig_event_source(
                    world
                        .get::<Rig>(id)?
                        .ok_or("Rig observations require a rig")?,
                ),
            ))
        }
        AnimationProducer::Controller => engine_core::canonical_hash(&(
            "controller-observations-v1",
            rig_event_source(
                world
                    .get::<Rig>(id)?
                    .ok_or("Controller observations require a rig")?,
            ),
            world
                .get::<AnimationController>(id)?
                .ok_or("Controller observations require a controller")?,
        )),
    }
}

/// Begin even paused frames so consumers distinguish an empty completed sample
/// from old occurrences. Commands in a frame append without erasing the previous
/// frame: behavior owner ordering cannot change another owner's observation.
#[doc(hidden)]
pub fn begin_frame(
    world: &mut EngineWorld,
    id: &str,
    producer: AnimationProducer,
) -> Result<(), String> {
    if let Some(handle) = world.entity_handle(id) {
        return begin_frame_by_handle(world, handle, producer);
    }
    let tick = world.tick();
    let hash = source_hash(world, id, producer)?;
    world.insert(id, AnimationObservations::default())?;
    let stream = world
        .get_mut::<AnimationObservations>(id)
        .unwrap()
        .streams
        .entry(producer)
        .or_insert_with(|| AnimationObservationStream {
            source_hash: hash,
            frames: Vec::new(),
        });
    if stream.frames.len() == 2 {
        stream.frames.remove(0);
    }
    stream.frames.push(AnimationObservationFrame {
        tick,
        occurrences: Vec::new(),
    });
    Ok(())
}

pub(crate) fn begin_frame_by_handle(
    world: &mut EngineWorld,
    handle: EntityHandle,
    producer: AnimationProducer,
) -> Result<(), String> {
    let tick = world.tick();
    let (has_obs, has_stream) = match world.get_by_handle::<AnimationObservations>(handle) {
        Some(value) => match value.streams.get(&producer) {
            Some(stream) => {
                if stream.frames.last().is_some_and(|frame| frame.tick == tick) {
                    return Ok(());
                }
                (true, true)
            }
            None => (true, false),
        },
        None => (false, false),
    };
    if has_stream {
        let stream = world
            .get_mut_by_handle::<AnimationObservations>(handle)
            .unwrap()
            .streams
            .get_mut(&producer)
            .unwrap();
        // A respawned producer can carry its initial observation frame. Across
        // a forward gap there is no previous-tick occurrence to preserve.
        if stream
            .frames
            .last()
            .is_some_and(|frame| tick.saturating_sub(frame.tick) > 1)
        {
            stream.frames.clear();
        } else if stream.frames.len() == 2 {
            stream.frames.remove(0);
        }
        stream.frames.push(AnimationObservationFrame {
            tick,
            occurrences: Vec::new(),
        });
        return Ok(());
    }
    let id = world
        .entity_id(handle)
        .ok_or("Unknown entity for animation observation")?
        .to_owned();
    let hash = source_hash(world, &id, producer)?;
    if !has_obs {
        world.insert(&id, AnimationObservations::default())?;
    }
    let stream = world
        .get_mut_by_handle::<AnimationObservations>(handle)
        .unwrap()
        .streams
        .entry(producer)
        .or_insert_with(|| AnimationObservationStream {
            source_hash: hash,
            frames: Vec::new(),
        });
    if stream.frames.len() == 2 {
        stream.frames.remove(0);
    }
    stream.frames.push(AnimationObservationFrame {
        tick,
        occurrences: Vec::new(),
    });
    Ok(())
}

/// Zero-delta admission creates new producer streams without advancing or
/// trimming retained frames. Unrelated layer changes preserve exact observations.
#[doc(hidden)]
pub fn ensure_stream(
    world: &mut EngineWorld,
    id: &str,
    producer: AnimationProducer,
) -> Result<(), String> {
    if world
        .get::<AnimationObservations>(id)
        .is_some_and(|value| value.streams.contains_key(&producer))
    {
        return Ok(());
    }
    begin_frame(world, id, producer)
}
#[doc(hidden)]
pub fn record(
    world: &mut EngineWorld,
    id: &str,
    producer: AnimationProducer,
    occurrence: AnimationOccurrence,
) -> Result<(), String> {
    begin_frame(world, id, producer)?;
    let frame = world
        .get_mut::<AnimationObservations>(id)
        .unwrap()
        .streams
        .get_mut(&producer)
        .unwrap()
        .frames
        .last_mut()
        .unwrap();
    if let Err(index) = frame.occurrences.binary_search(&occurrence) {
        if frame.occurrences.len() == MAX_ANIMATION_OCCURRENCES {
            return Err("Animation observation frame exceeds 256 distinct occurrences".into());
        }
        frame.occurrences.insert(index, occurrence);
    }
    Ok(())
}

/// Pure in-place mirror of [`begin_frame`] for parallel write systems staging
/// `AnimationObservations` mutations into `ParallelWriteBuffer`. Returns `true`
/// when `obs` was modified.
pub(crate) fn begin_frame_in_place(
    obs: &mut AnimationObservations,
    producer: AnimationProducer,
    tick: u64,
    source_hash: &str,
) -> bool {
    if let Some(stream) = obs.streams.get_mut(&producer) {
        if stream.frames.last().is_some_and(|frame| frame.tick == tick) {
            return false;
        }
        if stream
            .frames
            .last()
            .is_some_and(|frame| tick.saturating_sub(frame.tick) > 1)
        {
            stream.frames.clear();
        } else if stream.frames.len() == 2 {
            stream.frames.remove(0);
        }
        stream.frames.push(AnimationObservationFrame {
            tick,
            occurrences: Vec::new(),
        });
        return true;
    }
    obs.streams.insert(
        producer,
        AnimationObservationStream {
            source_hash: source_hash.to_owned(),
            frames: vec![AnimationObservationFrame {
                tick,
                occurrences: Vec::new(),
            }],
        },
    );
    true
}

/// Pure in-place mirror of [`record`] for parallel write systems.
pub(crate) fn record_in_place(
    obs: &mut AnimationObservations,
    producer: AnimationProducer,
    tick: u64,
    source_hash: &str,
    occurrence: AnimationOccurrence,
) -> Result<(), String> {
    begin_frame_in_place(obs, producer, tick, source_hash);
    let frame = obs
        .streams
        .get_mut(&producer)
        .unwrap()
        .frames
        .last_mut()
        .unwrap();
    if let Err(index) = frame.occurrences.binary_search(&occurrence) {
        if frame.occurrences.len() == MAX_ANIMATION_OCCURRENCES {
            return Err("Animation observation frame exceeds 256 distinct occurrences".into());
        }
        frame.occurrences.insert(index, occurrence);
    }
    Ok(())
}

#[doc(hidden)]
pub fn adopt_sprite_source(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let hash = crate::sprite_animation_source_hash(
        world
            .get::<SpriteAnimation>(id)
            .ok_or("Sprite source missing")?,
    )?;
    if let Some(value) = world.get_mut::<AnimationObservations>(id)
        && value
            .streams
            .get(&AnimationProducer::Sprite)
            .is_some_and(|stream| stream.source_hash != hash)
    {
        value.streams.remove(&AnimationProducer::Sprite);
    }
    begin_frame(world, id, AnimationProducer::Sprite)?;
    world
        .get_mut::<AnimationObservations>(id)
        .unwrap()
        .streams
        .get_mut(&AnimationProducer::Sprite)
        .unwrap()
        .source_hash = hash;
    Ok(())
}

/// Read presence in the exact prior completed tick, without consuming shared
/// observations. Tick zero initialization is first observable on tick one.
pub fn animation_occurred(
    world: &EngineWorld,
    id: &str,
    producer: AnimationProducer,
    clip: &str,
    kind: AnimationOccurrenceKind,
    marker: Option<&str>,
    evaluation_tick: u64,
) -> bool {
    let Some(previous) = evaluation_tick.checked_sub(1) else {
        return false;
    };
    world
        .get::<AnimationObservations>(id)
        .and_then(|value| value.streams.get(&producer))
        .and_then(|stream| stream.frames.iter().find(|frame| frame.tick == previous))
        .is_some_and(|frame| {
            frame
                .occurrences
                .binary_search_by(|occ| {
                    occ.clip
                        .as_str()
                        .cmp(clip)
                        .then_with(|| occ.kind.cmp(&kind))
                        .then_with(|| occ.marker.as_deref().cmp(&marker))
                })
                .is_ok()
        })
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let missing_stream = |view: &engine_core::EntityView<'_>, producer: AnimationProducer| {
        view.get::<AnimationObservations>()
            .is_none_or(|value| !value.streams.contains_key(&producer))
    };
    if (world.has_component_type::<crate::SpriteAnimationState>()
        && world
            .iter_views_with::<crate::SpriteAnimationState>()
            .any(|(view, _)| missing_stream(&view, AnimationProducer::Sprite)))
        || (world.has_component_type::<crate::RigState>()
            && world
                .iter_views_with::<crate::RigState>()
                .any(|(view, _)| missing_stream(&view, AnimationProducer::Rig)))
        || (world.has_component_type::<crate::AnimationControllerState>()
            && world
                .iter_views_with::<crate::AnimationControllerState>()
                .any(|(view, _)| missing_stream(&view, AnimationProducer::Controller)))
    {
        return Err(
            "Animation playback state is missing its authoritative observation stream".into(),
        );
    }
    if !world.has_component_type::<AnimationObservations>() {
        return Ok(());
    }
    let world_tick = world.tick();
    for (view, value) in world.iter_views_with::<AnimationObservations>() {
        validate_animation_observations(value)?;
        for (producer, stream) in &value.streams {
            if !source_hash_matches_view(&view, *producer, &stream.source_hash)? {
                return Err("Animation observations disagree with their producer source".into());
            }
            if stream.frames.last().is_none_or(|frame| {
                frame.tick != world_tick && frame.tick.checked_add(1) != Some(world_tick)
            }) {
                return Err(
                    "Animation observation latest frame does not match the simulation clock".into(),
                );
            }
            for frame in &stream.frames {
                if frame.tick > world_tick {
                    return Err("Animation observations are ahead of the world clock".into());
                }
                for event in &frame.occurrences {
                    validate_occurrence(&view, *producer, event)?;
                }
            }
        }
    }
    Ok(())
}
fn validate_occurrence(
    view: &engine_core::EntityView<'_>,
    producer: AnimationProducer,
    event: &AnimationOccurrence,
) -> Result<(), String> {
    if producer == AnimationProducer::Controller
        && !controller_emits_clip(view.get::<AnimationController>().unwrap(), &event.clip)
    {
        return Err("Animation occurrence clip is not an explicit controller event source".into());
    }
    let (looped, marker_exists) = if producer == AnimationProducer::Sprite {
        let clip = view
            .get::<SpriteAnimation>()
            .unwrap()
            .clips
            .get(&event.clip)
            .ok_or("Animation occurrence clip is missing")?;
        (
            clip.looped,
            clip.frames.iter().any(|step| step.marker == event.marker),
        )
    } else {
        let clip = view
            .get::<Rig>()
            .unwrap()
            .clips
            .get(&event.clip)
            .ok_or("Animation occurrence clip is missing")?;
        (
            clip.looped,
            clip.markers
                .iter()
                .any(|marker| Some(&marker.name) == event.marker.as_ref()),
        )
    };
    if match event.kind {
        AnimationOccurrenceKind::Marker => !marker_exists,
        AnimationOccurrenceKind::Looped => !looped,
        AnimationOccurrenceKind::Finished => looped,
    } {
        return Err("Animation occurrence disagrees with its authored clip".into());
    }
    Ok(())
}
#[doc(hidden)]
pub fn controller_emits_clip(controller: &crate::AnimationController, clip_name: &str) -> bool {
    use crate::{AnimationEventPolicy, BlendNode};
    for state in controller.states.values() {
        let Some(graph) = controller.graphs.get(&state.graph) else {
            continue;
        };
        let leaf_matches = |leaf: &str| {
            matches!(
                graph.nodes.get(leaf),
                Some(BlendNode::Clip { clip }) if clip == clip_name
            )
        };
        match &state.events {
            AnimationEventPolicy::None => {}
            AnimationEventPolicy::Leaf { leaf } => {
                if leaf_matches(leaf) {
                    return true;
                }
            }
            AnimationEventPolicy::Sources { sources, .. } => {
                if sources.iter().any(|source| leaf_matches(&source.leaf)) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AnimationObservations>(ANIMATION_OBSERVATIONS, json!({
        "scope":"runtime",
        "description":"Producer-written source-bound animation occurrence presence. Two frames preserve the prior completed tick while same-tick commands append. Independent observers do not consume; no diagnostic event-history scan.",
        "limits":{"frames_per_producer":2,"distinct_occurrences_per_frame":MAX_ANIMATION_OCCURRENCES},
        "fields":{"streams":"map sprite|rig|controller -> {source_hash,frames:[{tick,occurrences:[{clip,kind:marker|looped|finished,marker:null|string}]}]}"}
    }), validate_animation_observations)?;
    let registry = builder.model_registry_mut();
    registry.share_identical_component_decode::<AnimationObservations>(ANIMATION_OBSERVATIONS)?;
    registry.register_context_scene_validator(
        "engine.animation_observations.scene@1",
        validate_scene,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.animation_observations.scene@1",
        &[ANIMATION_OBSERVATIONS],
        &[],
        false,
        false,
    )?;
    builder.register_scene_validator_live_guard(
        "engine.animation_observations.scene@1",
        &[ANIMATION_OBSERVATIONS],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            let Some(obs) = view.get::<AnimationObservations>() else {
                return true;
            };
            obs.streams.keys().all(|producer| match producer {
                AnimationProducer::Sprite => view.get::<SpriteAnimation>().is_some(),
                AnimationProducer::Rig => view.get::<Rig>().is_some(),
                AnimationProducer::Controller => view.get::<AnimationController>().is_some(),
            })
        },
    )?;
    Ok(())
}

fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    context
        .scene()
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            if !entity.components.contains_key(ANIMATION_OBSERVATIONS) {
                return None;
            }
            let check = |value: &AnimationObservations| -> Result<(), String> {
                for producer in value.streams.keys() {
                    let required = match producer {
                        AnimationProducer::Sprite => crate::SPRITE_ANIMATION,
                        AnimationProducer::Rig => crate::RIG,
                        AnimationProducer::Controller => crate::ANIMATION_CONTROLLER,
                    };
                    if !entity.components.contains_key(required) {
                        return Err("Animation observation producer is missing".into());
                    }
                }
                Ok(())
            };
            // Borrow withheld live observations directly during runtime validation;
            // reuse the component validator's immutable decode for authored JSON.
            let result = if let Some(live) =
                context.runtime_component::<AnimationObservations>(id, ANIMATION_OBSERVATIONS)
            {
                check(live)
            } else {
                context
                    .decode::<AnimationObservations>(id, ANIMATION_OBSERVATIONS)
                    .and_then(|value| check(&value.expect("The authored component exists")))
            };
            result.err().map(|error| {
                Diagnostic::new(
                    "animation_observations",
                    format!("/entities/{id}/components/{ANIMATION_OBSERVATIONS}"),
                    error,
                )
            })
        })
        .collect()
}

impl engine_core::CheckedComponentEncoder for AnimationObservations {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        let AnimationObservations { streams } = self;
        let mut streams_map = serde_json::Map::new();
        for (producer, stream) in streams {
            let producer_key = match producer {
                AnimationProducer::Sprite => "sprite",
                AnimationProducer::Rig => "rig",
                AnimationProducer::Controller => "controller",
            };
            let AnimationObservationStream {
                source_hash,
                frames,
            } = stream;
            let mut encoded_frames = Vec::with_capacity(frames.len());
            for frame in frames {
                let AnimationObservationFrame { tick, occurrences } = frame;
                let mut encoded_occurrences = Vec::with_capacity(occurrences.len());
                for occ in occurrences {
                    let AnimationOccurrence { clip, kind, marker } = occ;
                    let mut occ_map = serde_json::Map::new();
                    occ_map.insert("clip".into(), serde_json::Value::String(clip.clone()));
                    occ_map.insert(
                        "kind".into(),
                        serde_json::Value::String(
                            match kind {
                                AnimationOccurrenceKind::Marker => "marker",
                                AnimationOccurrenceKind::Looped => "looped",
                                AnimationOccurrenceKind::Finished => "finished",
                            }
                            .into(),
                        ),
                    );
                    occ_map.insert(
                        "marker".into(),
                        match marker {
                            Some(m) => serde_json::Value::String(m.clone()),
                            None => serde_json::Value::Null,
                        },
                    );
                    encoded_occurrences.push(serde_json::Value::Object(occ_map));
                }
                let mut frame_map = serde_json::Map::new();
                frame_map.insert(
                    "tick".into(),
                    engine_core::u64_to_json_checked(*tick, name)?,
                );
                frame_map.insert(
                    "occurrences".into(),
                    serde_json::Value::Array(encoded_occurrences),
                );
                encoded_frames.push(serde_json::Value::Object(frame_map));
            }
            let mut stream_map = serde_json::Map::new();
            stream_map.insert(
                "source_hash".into(),
                serde_json::Value::String(source_hash.clone()),
            );
            stream_map.insert("frames".into(), serde_json::Value::Array(encoded_frames));
            streams_map.insert(producer_key.into(), serde_json::Value::Object(stream_map));
        }
        let mut root = serde_json::Map::new();
        root.insert("streams".into(), serde_json::Value::Object(streams_map));
        Ok(serde_json::Value::Object(root))
    }
}
