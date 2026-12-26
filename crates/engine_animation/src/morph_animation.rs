//! Deterministic mesh-local weight animation. Explicit clocks and frozen fades
//! are checkpoint data; GPU deformation never feeds state back into playback.
use crate::Keyframe;
use engine_core::{
    Component, EngineBuilder, EngineWorld, MAX_TICK, MORPH_WEIGHTS, MorphWeights, TickContext,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const MORPH_ANIMATION: &str = "engine.morph_animation@1";
pub const MORPH_ANIMATION_STATE: &str = "engine.morph_animation_state@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphAnimation {
    pub rest_weights: Vec<f32>,
    pub clips: BTreeMap<String, MorphClip>,
    #[serde(default)]
    pub autoplay: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphClip {
    pub duration_ticks: u32,
    #[serde(default)]
    pub looped: bool,
    /// Values use source morph target order. Fixed-tick imported keys preserve
    /// baked source STEP/CUBICSPLINE behavior; authored gaps interpolate linearly.
    pub keys: Vec<Keyframe>,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphAnimationState {
    pub clip: Option<String>,
    pub playing: bool,
    pub position_ticks: u32,
    pub cycles: u64,
    pub fade: Option<MorphFade>,
    pub sampled_tick: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphFade {
    pub from_weights: Vec<f32>,
    pub elapsed_ticks: u32,
    pub duration_ticks: u32,
}
fn weights(values: &[f32]) -> Result<(), String> {
    MorphWeights {
        weights: values.to_vec(),
    }
    .validate()
}
fn valid_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 96 && !value.chars().any(char::is_control)
}
pub fn validate_morph_animation(animation: &MorphAnimation) -> Result<(), String> {
    weights(&animation.rest_weights)?;
    if animation.clips.is_empty()
        || animation.clips.len() > 32
        || animation
            .autoplay
            .as_ref()
            .is_some_and(|name| !animation.clips.contains_key(name))
        || animation
            .clips
            .values()
            .map(|c| c.keys.len() * animation.rest_weights.len())
            .sum::<usize>()
            > 131072
    {
        return Err(
            "Morph animation requires 1..32 clips, known autoplay and at most 131072 scalar keys"
                .into(),
        );
    }
    for (name, clip) in &animation.clips {
        if !valid_name(name)
            || clip.duration_ticks == 0
            || clip.duration_ticks > 216000
            || clip.keys.is_empty()
            || clip.keys.len() > 36001
            || clip.keys[0].tick != 0
            || clip.keys.windows(2).any(|w| w[0].tick >= w[1].tick)
        {
            return Err("Morph clips need bounded names, duration 1..216000 and 1..36001 increasing keys starting at zero".into());
        }
        for key in &clip.keys {
            weights(&key.value)?;
            if key.value.len() != animation.rest_weights.len() || key.tick > clip.duration_ticks {
                return Err("Morph keys must match rest target count and clip duration".into());
            }
        }
    }
    Ok(())
}
fn validate_state(state: &MorphAnimationState) -> Result<(), String> {
    if state.position_ticks > 216000
        || state.cycles > MAX_TICK
        || state.sampled_tick > MAX_TICK
        || state.clip.as_ref().is_some_and(|v| !valid_name(v))
    {
        return Err("Morph state has invalid names or clock bounds".into());
    }
    if let Some(fade) = &state.fade {
        weights(&fade.from_weights)?;
        if fade.duration_ticks == 0
            || fade.duration_ticks > 3600
            || fade.elapsed_ticks >= fade.duration_ticks
        {
            return Err("Morph fade requires 1..3600 duration and unfinished elapsed clock".into());
        }
    }
    Ok(())
}
fn evaluate(animation: &MorphAnimation, state: &MorphAnimationState) -> Result<Vec<f32>, String> {
    validate_morph_animation(animation)?;
    validate_state(state)?;
    let mut output = if let Some(name) = &state.clip {
        let clip = animation.clips.get(name).ok_or("Unknown morph clip")?;
        if state.position_ticks > clip.duration_ticks
            || (!clip.looped && state.cycles != 0)
            || (clip.looped && state.position_ticks == clip.duration_ticks)
        {
            return Err("Morph clock is outside the clip's canonical range".into());
        }
        let right = clip
            .keys
            .partition_point(|k| k.tick <= state.position_ticks);
        if right == clip.keys.len() {
            clip.keys.last().unwrap().value.clone()
        } else {
            let a = &clip.keys[right - 1];
            let b = &clip.keys[right];
            let t = (state.position_ticks - a.tick) as f32 / (b.tick - a.tick) as f32;
            a.value
                .iter()
                .zip(&b.value)
                .map(|(a, b)| a + (b - a) * t)
                .collect()
        }
    } else {
        if state.position_ticks != 0 || state.cycles != 0 || state.playing || state.fade.is_some() {
            return Err("Unselected morph playback must remain at rest".into());
        }
        animation.rest_weights.clone()
    };
    if let Some(fade) = &state.fade {
        if fade.from_weights.len() != output.len() {
            return Err("Morph fade target count differs from rest".into());
        }
        let t = fade.elapsed_ticks as f32 / fade.duration_ticks as f32;
        if t == 0. {
            return Ok(fade.from_weights.clone());
        }
        for (to, from) in output.iter_mut().zip(&fade.from_weights) {
            *to = *from + (*to - *from) * t;
        }
    }
    weights(&output)?;
    Ok(output)
}
fn apply(world: &mut EngineWorld, id: &str, mut state: MorphAnimationState) -> Result<(), String> {
    let animation = world
        .get::<MorphAnimation>(id)
        .ok_or("Entity lacks morph animation")?;
    let values = evaluate(animation, &state)?;
    if world.get::<MorphWeights>(id).is_none() {
        return Err("Morph animation requires MorphWeights on the same mesh entity".into());
    }
    state.sampled_tick = world.tick();
    world.insert(id, MorphWeights { weights: values })?;
    world.insert(id, state)
}
fn ensure(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.get::<MorphAnimationState>(id).is_none() {
        let animation = world
            .get::<MorphAnimation>(id)
            .ok_or("Entity lacks morph animation")?;
        apply(
            world,
            id,
            MorphAnimationState {
                clip: animation.autoplay.clone(),
                playing: animation.autoplay.is_some(),
                position_ticks: 0,
                cycles: 0,
                fade: None,
                sampled_tick: world.tick(),
            },
        )?;
    }
    Ok(())
}
/// Select/restart a clip with a frozen visual crossfade. Repeated play preserves
/// the current clock unless restart is explicitly requested.
pub fn play_morph_animation(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
    restart: bool,
) -> Result<(), String> {
    if fade_ticks > 3600
        || !world
            .get::<MorphAnimation>(id)
            .is_some_and(|a| a.clips.contains_key(clip))
    {
        return Err("Unknown morph clip or fade exceeds 3600 ticks".into());
    }
    ensure(world, id)?;
    let previous = world.get::<MorphAnimationState>(id).unwrap();
    if !restart && previous.clip.as_deref() == Some(clip) {
        return Ok(());
    }
    let from_weights = evaluate(world.get::<MorphAnimation>(id).unwrap(), previous)?;
    apply(
        world,
        id,
        MorphAnimationState {
            clip: Some(clip.into()),
            playing: true,
            position_ticks: 0,
            cycles: 0,
            fade: (fade_ticks > 0).then_some(MorphFade {
                from_weights,
                elapsed_ticks: 0,
                duration_ticks: fade_ticks,
            }),
            sampled_tick: world.tick(),
        },
    )
}
pub fn pause_morph_animation(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure(world, id)?;
    world.get_mut::<MorphAnimationState>(id).unwrap().playing = false;
    Ok(())
}
pub fn resume_morph_animation(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure(world, id)?;
    let state = world.get_mut::<MorphAnimationState>(id).unwrap();
    state.playing = state.clip.is_some();
    Ok(())
}
pub fn seek_morph_animation(
    world: &mut EngineWorld,
    id: &str,
    elapsed_ticks: u64,
) -> Result<(), String> {
    if elapsed_ticks > MAX_TICK {
        return Err("Morph seek exceeds clock bound".into());
    }
    ensure(world, id)?;
    let mut state = world.get::<MorphAnimationState>(id).unwrap().clone();
    let animation = world.get::<MorphAnimation>(id).unwrap();
    validate_morph_animation(animation)?;
    let clip = animation
        .clips
        .get(state.clip.as_deref().ok_or("No morph clip selected")?)
        .ok_or("Unknown morph clip")?;
    state.position_ticks = if clip.looped {
        (elapsed_ticks % clip.duration_ticks as u64) as u32
    } else {
        elapsed_ticks.min(clip.duration_ticks as u64) as u32
    };
    state.cycles = if clip.looped {
        elapsed_ticks / clip.duration_ticks as u64
    } else {
        0
    };
    state.fade = None;
    apply(world, id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<MorphAnimation>() {
        return Ok(());
    }
    for id in world.query::<MorphAnimation>() {
        ensure(world, &id)?;
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<MorphAnimation>() {
        return Ok(());
    }
    initialize(world, context)?;
    for id in world.query::<MorphAnimation>() {
        if !world.get::<MorphAnimationState>(&id).unwrap().playing {
            continue;
        }
        let mut state = world.get::<MorphAnimationState>(&id).unwrap().clone();
        let animation = world.get::<MorphAnimation>(&id).unwrap();
        evaluate(animation, &state)?;
        let clip = &animation.clips[state.clip.as_ref().unwrap()];
        if clip.looped && state.position_ticks + 1 >= clip.duration_ticks {
            state.position_ticks = 0;
            state.cycles = state
                .cycles
                .checked_add(1)
                .filter(|c| *c <= MAX_TICK)
                .ok_or("Morph cycle overflow")?;
        } else {
            state.position_ticks = (state.position_ticks + 1).min(clip.duration_ticks);
        }
        if let Some(fade) = &mut state.fade {
            fade.elapsed_ticks += 1;
            if fade.elapsed_ticks >= fade.duration_ticks {
                state.fade = None;
            }
        }
        if !clip.looped && state.position_ticks == clip.duration_ticks && state.fade.is_none() {
            state.playing = false;
        }
        apply(world, &id, state)?;
    }
    Ok(())
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<MorphAnimation>() {
        return Ok(());
    }
    let mut weight_writes = Vec::new();
    let mut state_writes = Vec::new();
    for (handle, animation) in world.iter_handles::<MorphAnimation>()? {
        if world.get_by_handle::<MorphWeights>(handle)?.is_none() {
            return Err("Morph animation requires MorphWeights on the same mesh entity".into());
        }
        let (mut state, was_missing) = match world.get_by_handle::<MorphAnimationState>(handle)? {
            Some(existing) => (existing.clone(), false),
            None => {
                let init = MorphAnimationState {
                    clip: animation.autoplay.clone(),
                    playing: animation.autoplay.is_some(),
                    position_ticks: 0,
                    cycles: 0,
                    fade: None,
                    sampled_tick: world.tick(),
                };
                evaluate(animation, &init)?;
                (init, true)
            }
        };
        if !state.playing {
            if was_missing {
                let values = evaluate(animation, &state)?;
                state.sampled_tick = world.tick();
                weight_writes.push((handle, MorphWeights { weights: values }));
                state_writes.push((handle, state));
            }
            continue;
        }
        evaluate(animation, &state)?;
        let clip = &animation.clips[state.clip.as_ref().unwrap()];
        if clip.looped && state.position_ticks + 1 >= clip.duration_ticks {
            state.position_ticks = 0;
            state.cycles = state
                .cycles
                .checked_add(1)
                .filter(|c| *c <= MAX_TICK)
                .ok_or("Morph cycle overflow")?;
        } else {
            state.position_ticks = (state.position_ticks + 1).min(clip.duration_ticks);
        }
        if let Some(fade) = &mut state.fade {
            fade.elapsed_ticks += 1;
            if fade.elapsed_ticks >= fade.duration_ticks {
                state.fade = None;
            }
        }
        if !clip.looped && state.position_ticks == clip.duration_ticks && state.fade.is_none() {
            state.playing = false;
        }
        let values = evaluate(animation, &state)?;
        state.sampled_tick = world.tick();
        weight_writes.push((handle, MorphWeights { weights: values }));
        state_writes.push((handle, state));
    }
    if !weight_writes.is_empty() {
        out.set_components_by_handle(weight_writes)?;
    }
    if !state_writes.is_empty() {
        out.set_components_by_handle(state_writes)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<MorphAnimationState>() {
        return Ok(());
    }
    for (view, state) in world.iter_views_with::<MorphAnimationState>() {
        let animation = view
            .get::<MorphAnimation>()
            .ok_or("Morph state lacks animation")?;
        if state.sampled_tick > world.tick()
            || view.get::<MorphWeights>().map(|w| &w.weights) != Some(&evaluate(animation, state)?)
        {
            return Err("Morph weights disagree with checkpointed playback and frozen fade".into());
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<MorphAnimation>(MORPH_ANIMATION,json!({
        "requires":[MORPH_WEIGHTS,"engine.mesh@1"],
        "description":"Deterministic source-order weight clips with explicit independent clock and frozen crossfades; 1..32 targets/clips, 131072 scalar keys. Does not implicitly share Rig or controller clocks.",
        "fields":{"rest_weights":"1..32 finite weights [-8,8]", "clips":"name -> {duration_ticks:1..216000,looped:bool,keys:[{tick,value:weights}]}","autoplay":"clip name or null"}
    }),validate_morph_animation)?;
    builder.register_component::<MorphAnimationState>(MORPH_ANIMATION_STATE,json!({"scope":"runtime","requires":[MORPH_ANIMATION],"description":"Exact clock plus frozen source weights. Restore reconstructs MorphWeights and rejects mismatched output.","fields":{"clip":"name or null","playing":"bool","position_ticks":"canonical fixed-tick position","cycles":"bounded loop count","fade":"{from_weights,elapsed_ticks,duration_ticks} or null","sampled_tick":"last output sample tick"}}),validate_state)?;
    builder.enable_runtime_component_validation::<MorphAnimation>(MORPH_ANIMATION, |a| {
        a.rest_weights.iter().all(|&v| crate::wire_f32(v))
            && a.clips.values().all(|c| {
                c.keys
                    .iter()
                    .all(|k| k.value.iter().all(|&v| crate::wire_f32(v)))
            })
    })?;
    builder.enable_runtime_component_hash::<MorphAnimation>(MORPH_ANIMATION)?;
    builder.enable_runtime_component_validation::<MorphAnimationState>(
        MORPH_ANIMATION_STATE,
        |s| {
            crate::wire_u64(s.cycles)
                && crate::wire_u64(s.sampled_tick)
                && s.fade
                    .as_ref()
                    .is_none_or(|f| f.from_weights.iter().all(|&v| crate::wire_f32(v)))
        },
    )?;
    builder.enable_runtime_component_hash::<MorphAnimationState>(MORPH_ANIMATION_STATE)?;
    Ok(())
}
