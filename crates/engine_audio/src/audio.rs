use engine_core::{Component, EngineWorld, TickContext};
use serde::{Deserialize, Serialize};
fn gain() -> f32 {
    1.
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioSource {
    pub asset: String,
    #[serde(default = "gain")]
    pub gain: f32,
    #[serde(default)]
    pub looped: bool,
    #[serde(default)]
    pub spatial: bool,
    #[serde(default)]
    pub autoplay: bool,
    #[serde(default)]
    pub duration_ticks: Option<u32>,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioState {
    pub playing: bool,
    pub position_ticks: u64,
    pub generation: u32,
}
pub fn validate_audio(source: &AudioSource) -> Result<(), String> {
    if !crate::asset_id(&source.asset)
        || !source.gain.is_finite()
        || !(0.0..=4.0).contains(&source.gain)
        || source.duration_ticks.is_some_and(|n| n == 0 || n > 216000)
    {
        return Err(
            "Audio requires SHA256 asset, gain0..4 and optional duration1..216000 ticks".into(),
        );
    }
    Ok(())
}
pub fn validate_audio_state(state: &AudioState) -> Result<(), String> {
    if state.position_ticks > engine_core::MAX_TICK {
        Err("Audio transport exceeds safe tick range".into())
    } else {
        Ok(())
    }
}
// A source attached after the audio system may remain implicit until next tick.
fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let autoplay = world
        .get::<AudioSource>(id)
        .ok_or("Entity has no audio source")?
        .autoplay;
    if world.get::<AudioState>(id).is_none() {
        world.insert(
            id,
            AudioState {
                playing: autoplay,
                ..Default::default()
            },
        )?;
    }
    Ok(())
}
fn change(
    world: &mut EngineWorld,
    id: &str,
    playing: Option<bool>,
    position: Option<u64>,
    restart: bool,
) -> Result<(), String> {
    let source = world
        .get::<AudioSource>(id)
        .ok_or("Entity has no audio source")?;
    if position.is_some_and(|p| {
        p > engine_core::MAX_TICK || source.duration_ticks.is_some_and(|d| p > d as u64)
    }) {
        return Err("Audio seek exceeds transport duration/range".into());
    }
    ensure_state(world, id)?;
    let mut state = world
        .get::<AudioState>(id)
        .ok_or("Missing audio transport state")?
        .clone();
    if restart {
        state.generation = state
            .generation
            .checked_add(1)
            .ok_or("Audio generation counter overflow")?;
    }
    if let Some(value) = playing {
        state.playing = value;
    }
    if let Some(value) = position {
        state.position_ticks = value;
    }
    world.insert(id, state)
}
pub fn play_audio(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let source = world
        .get::<AudioSource>(id)
        .ok_or("Entity has no audio source")?;
    let state = world
        .get::<AudioState>(id)
        .ok_or("Missing audio transport state")?;
    let position = if source
        .duration_ticks
        .is_some_and(|d| state.position_ticks >= d as u64)
    {
        Some(0)
    } else {
        None
    };
    change(world, id, Some(true), position, true)
}
pub fn pause_audio(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    change(world, id, Some(false), None, false)
}
pub fn stop_audio(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    change(world, id, Some(false), Some(0), true)
}
pub fn seek_audio(world: &mut EngineWorld, id: &str, tick: u64) -> Result<(), String> {
    change(world, id, None, Some(tick), true)
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() {
        return Ok(());
    }
    for id in world.query::<AudioSource>() {
        ensure_state(world, &id)?;
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() {
        return Ok(());
    }
    for id in world.query::<AudioSource>() {
        ensure_state(world, &id)?;
        {
            let state = world
                .get::<AudioState>(&id)
                .ok_or("Missing audio transport")?;
            if !state.playing || !world.is_entity_active(&id) {
                continue;
            }
        }
        let source = world.get::<AudioSource>(&id).unwrap().clone();
        let mut state = world.get::<AudioState>(&id).unwrap().clone();
        state.position_ticks = state
            .position_ticks
            .checked_add(1)
            .filter(|n| *n <= engine_core::MAX_TICK)
            .ok_or("Audio transport reached tick limit")?;
        if let Some(duration) = source.duration_ticks
            && state.position_ticks >= duration as u64
        {
            if source.looped {
                state.position_ticks %= duration as u64;
                world.emit("audio.looped", &id, None, "Audio transport looped");
            } else {
                state.position_ticks = duration as u64;
                state.playing = false;
                world.emit("audio.finished", &id, None, "Audio transport finished");
            }
        }
        world.insert(&id, state)?;
    }
    Ok(())
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() {
        return Ok(());
    }
    for id in world.query::<AudioSource>()? {
        let source = world
            .get::<AudioSource>(&id)?
            .ok_or("Entity has no audio source")?;
        let (mut state, was_missing) = match world.get::<AudioState>(&id)? {
            Some(existing) => (existing.clone(), false),
            None => (
                AudioState {
                    playing: source.autoplay,
                    ..Default::default()
                },
                true,
            ),
        };
        if !state.playing || !world.is_entity_active(&id)? {
            if was_missing {
                out.set_component(&id, state)?;
            }
            continue;
        }
        state.position_ticks = state
            .position_ticks
            .checked_add(1)
            .filter(|n| *n <= engine_core::MAX_TICK)
            .ok_or("Audio transport reached tick limit")?;
        if let Some(duration) = source.duration_ticks
            && state.position_ticks >= duration as u64
        {
            if source.looped {
                state.position_ticks %= duration as u64;
                out.emit("audio.looped", &id, None, "Audio transport looped");
            } else {
                state.position_ticks = duration as u64;
                state.playing = false;
                out.emit("audio.finished", &id, None, "Audio transport finished");
            }
        }
        out.set_component(&id, state)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() {
        return Ok(());
    }
    for (view, source) in world.iter_views_with::<AudioSource>() {
        if let Some(state) = view.get::<AudioState>()
            && source
                .duration_ticks
                .is_some_and(|d| state.position_ticks > d as u64)
        {
            return Err("Audio position exceeds authored duration".into());
        }
    }
    Ok(())
}
