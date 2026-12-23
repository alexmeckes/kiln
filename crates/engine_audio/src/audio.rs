use engine_core::{Component, EngineWorld, EntityHandle, TickContext};
use serde::{Deserialize, Serialize};

const MAX_AUDIO_STEP_ENTRIES_CAP: usize = 256;
const MAX_AUDIO_ENTITY_ID_CAP: usize = 64;

#[derive(Clone, Copy)]
struct AudioStepEntry {
    handle: EntityHandle,
    autoplay: bool,
    duration_ticks: Option<u32>,
    looped: bool,
    missing_state: bool,
    active: bool,
}

#[derive(Default)]
struct AudioRuntimeScratch {
    entries: Vec<AudioStepEntry>,
    entity_id: String,
}

impl AudioRuntimeScratch {
    fn reset_and_cap(&mut self) {
        self.entries.clear();
        if self.entries.capacity() > MAX_AUDIO_STEP_ENTRIES_CAP {
            self.entries.shrink_to_fit();
        }
        self.entity_id.clear();
        if self.entity_id.capacity() > MAX_AUDIO_ENTITY_ID_CAP {
            self.entity_id.shrink_to_fit();
        }
    }
}

thread_local! {
    static AUDIO_RUNTIME_SCRATCH: std::cell::RefCell<AudioRuntimeScratch> =
        std::cell::RefCell::new(AudioRuntimeScratch::default());
}

fn with_audio_scratch<R>(f: impl FnOnce(&mut AudioRuntimeScratch) -> R) -> R {
    let mut scratch = AUDIO_RUNTIME_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = AUDIO_RUNTIME_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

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
fn ensure_state_by_handle(
    world: &mut EngineWorld,
    handle: EntityHandle,
    id: &str,
) -> Result<(), String> {
    let autoplay = world
        .get_by_handle::<AudioSource>(handle)
        .ok_or("Entity has no audio source")?
        .autoplay;
    if world.get_by_handle::<AudioState>(handle).is_none() {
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
    let handle = world
        .entity_handle(id)
        .ok_or("Entity has no audio source")?;
    let source = world
        .get_by_handle::<AudioSource>(handle)
        .ok_or("Entity has no audio source")?;
    let autoplay = source.autoplay;
    if position.is_some_and(|p| {
        p > engine_core::MAX_TICK || source.duration_ticks.is_some_and(|d| p > d as u64)
    }) {
        return Err("Audio seek exceeds transport duration/range".into());
    }
    if let Some(existing) = world.get_by_handle::<AudioState>(handle) {
        let next_gen = if restart {
            existing
                .generation
                .checked_add(1)
                .ok_or("Audio generation counter overflow")?
        } else {
            existing.generation
        };
        let state = world
            .get_mut_by_handle::<AudioState>(handle)
            .ok_or("Missing audio transport state")?;
        state.generation = next_gen;
        if let Some(value) = playing {
            state.playing = value;
        }
        if let Some(value) = position {
            state.position_ticks = value;
        }
        Ok(())
    } else {
        let mut state = AudioState {
            playing: autoplay,
            ..Default::default()
        };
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
}
pub fn play_audio(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let handle = world
        .entity_handle(id)
        .ok_or("Entity has no audio source")?;
    ensure_state_by_handle(world, handle, id)?;
    let source = world
        .get_by_handle::<AudioSource>(handle)
        .ok_or("Entity has no audio source")?;
    let state = world
        .get_by_handle::<AudioState>(handle)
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
    with_audio_scratch(|scratch| {
        scratch.entries.clear();
        for (handle, source) in world.iter_handles::<AudioSource>() {
            if world.get_by_handle::<AudioState>(handle).is_none() {
                scratch.entries.push(AudioStepEntry {
                    handle,
                    autoplay: source.autoplay,
                    duration_ticks: source.duration_ticks,
                    looped: source.looped,
                    missing_state: true,
                    active: true,
                });
            }
        }
        for idx in 0..scratch.entries.len() {
            let entry = scratch.entries[idx];
            if let Some(id) = world.entity_id(entry.handle) {
                scratch.entity_id.clear();
                scratch.entity_id.push_str(id);
                world.insert(
                    &scratch.entity_id,
                    AudioState {
                        playing: entry.autoplay,
                        ..Default::default()
                    },
                )?;
            }
        }
        Ok(())
    })
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() {
        return Ok(());
    }
    with_audio_scratch(|scratch| {
        scratch.entries.clear();
        let has_overrides = world.has_activation_overrides();
        for (handle, source) in world.iter_handles::<AudioSource>() {
            let active = if !has_overrides {
                true
            } else {
                world
                    .entity_view_by_handle(handle)
                    .is_some_and(|view| view.is_active())
            };
            match world.get_by_handle::<AudioState>(handle) {
                Some(state) => {
                    if !state.playing || !active {
                        continue;
                    }
                    scratch.entries.push(AudioStepEntry {
                        handle,
                        autoplay: source.autoplay,
                        duration_ticks: source.duration_ticks,
                        looped: source.looped,
                        missing_state: false,
                        active,
                    });
                }
                None => {
                    scratch.entries.push(AudioStepEntry {
                        handle,
                        autoplay: source.autoplay,
                        duration_ticks: source.duration_ticks,
                        looped: source.looped,
                        missing_state: true,
                        active,
                    });
                }
            }
        }
        for idx in 0..scratch.entries.len() {
            let entry = scratch.entries[idx];
            if entry.missing_state {
                let Some(id) = world.entity_id(entry.handle) else {
                    continue;
                };
                scratch.entity_id.clear();
                scratch.entity_id.push_str(id);
                if !entry.autoplay || !entry.active {
                    world.insert(
                        &scratch.entity_id,
                        AudioState {
                            playing: entry.autoplay,
                            ..Default::default()
                        },
                    )?;
                    continue;
                }
                let mut state = AudioState {
                    playing: true,
                    position_ticks: 1,
                    generation: 0,
                };
                if let Some(duration) = entry.duration_ticks
                    && state.position_ticks >= duration as u64
                {
                    if entry.looped {
                        state.position_ticks %= duration as u64;
                        world.emit(
                            "audio.looped",
                            &scratch.entity_id,
                            None,
                            "Audio transport looped",
                        );
                    } else {
                        state.position_ticks = duration as u64;
                        state.playing = false;
                        world.emit(
                            "audio.finished",
                            &scratch.entity_id,
                            None,
                            "Audio transport finished",
                        );
                    }
                }
                world.insert(&scratch.entity_id, state)?;
                continue;
            }
            let next_pos = world
                .get_by_handle::<AudioState>(entry.handle)
                .ok_or("Missing audio transport")?
                .position_ticks
                .checked_add(1)
                .filter(|n| *n <= engine_core::MAX_TICK)
                .ok_or("Audio transport reached tick limit")?;
            let mut event_kind: Option<(&'static str, &'static str)> = None;
            let state = world
                .get_mut_by_handle::<AudioState>(entry.handle)
                .ok_or("Missing audio transport")?;
            state.position_ticks = next_pos;
            if let Some(duration) = entry.duration_ticks
                && state.position_ticks >= duration as u64
            {
                if entry.looped {
                    state.position_ticks %= duration as u64;
                    event_kind = Some(("audio.looped", "Audio transport looped"));
                } else {
                    state.position_ticks = duration as u64;
                    state.playing = false;
                    event_kind = Some(("audio.finished", "Audio transport finished"));
                }
            }
            if let Some((kind, msg)) = event_kind
                && let Some(id) = world.entity_id(entry.handle)
            {
                scratch.entity_id.clear();
                scratch.entity_id.push_str(id);
                world.emit(kind, &scratch.entity_id, None, msg);
            }
        }
        Ok(())
    })
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() {
        return Ok(());
    }
    let mut updates: Vec<(String, AudioState)> = Vec::new();
    for (handle, source) in world.iter_handles::<AudioSource>()? {
        let (mut state, was_missing) = match world.get_by_handle::<AudioState>(handle)? {
            Some(existing) => (existing.clone(), false),
            None => (
                AudioState {
                    playing: source.autoplay,
                    ..Default::default()
                },
                true,
            ),
        };
        if !state.playing {
            if was_missing && let Some(id) = world.entity_id(handle)? {
                updates.push((id.to_owned(), state));
            }
            continue;
        }
        let Some(id) = world.entity_id(handle)? else {
            continue;
        };
        if !world.is_entity_active(id)? {
            if was_missing {
                updates.push((id.to_owned(), state));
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
                out.emit("audio.looped", id, None, "Audio transport looped");
            } else {
                state.position_ticks = duration as u64;
                state.playing = false;
                out.emit("audio.finished", id, None, "Audio transport finished");
            }
        }
        updates.push((id.to_owned(), state));
    }
    if !updates.is_empty() {
        out.set_components(updates)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AudioSource>() || !world.has_component_type::<AudioState>() {
        return Ok(());
    }
    for (_, source, state) in world.iter_pair_handles::<AudioSource, AudioState>() {
        if source
            .duration_ticks
            .is_some_and(|d| state.position_ticks > d as u64)
        {
            return Err("Audio position exceeds authored duration".into());
        }
    }
    Ok(())
}
