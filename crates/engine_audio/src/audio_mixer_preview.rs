use super::*;
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_model::{EntityDef, Scene};
const MIXER: &str = "a0d10000-0000-4000-8000-000000000001";
const MAX_PREVIEW_SCRATCH_CAP: usize = 128;

thread_local! {
    static PREVIEW_CMD_SCRATCH: std::cell::RefCell<Vec<AudioPreviewCommand>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn with_preview_scratch<R>(f: impl FnOnce(&mut Vec<AudioPreviewCommand>) -> R) -> R {
    let mut buf = PREVIEW_CMD_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut buf);
    buf.clear();
    if buf.capacity() > MAX_PREVIEW_SCRATCH_CAP {
        buf.shrink_to_fit();
    }
    let _ = PREVIEW_CMD_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = buf;
        }
    });
    result
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AudioPreviewCommand {
    Play {
        at: u32,
        cue: String,
        #[serde(default)]
        options: AudioPlayOptions,
    },
    Bus {
        at: u32,
        bus: String,
        gain: f32,
        fade_ticks: u32,
    },
    BusFlags {
        at: u32,
        bus: String,
        mute: bool,
        solo: bool,
    },
    Music {
        at: u32,
        state: String,
        quantize_ticks: u32,
        fade_ticks: u32,
    },
    Pause {
        at: u32,
        paused: bool,
    },
    Stop {
        at: u32,
        voice: u64,
    },
}
impl AudioPreviewCommand {
    pub fn at(&self) -> u32 {
        match self {
            Self::Play { at, .. }
            | Self::Bus { at, .. }
            | Self::BusFlags { at, .. }
            | Self::Music { at, .. }
            | Self::Pause { at, .. }
            | Self::Stop { at, .. } => *at,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioMixerPreview {
    pub state: AudioMixerState,
    pub mix: AudioMixFrame,
    pub decisions: Vec<AudioDecision>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Commands {
    entries: Vec<AudioPreviewCommand>,
}
fn commands_wire_eligible(commands: &Commands) -> bool {
    const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;
    commands.entries.iter().all(|cmd| match cmd {
        AudioPreviewCommand::Play { options, .. } => {
            validation::f32_wire_safe(options.gain)
                && options
                    .position
                    .is_none_or(|p| p.iter().copied().all(validation::f32_wire_safe))
        }
        AudioPreviewCommand::Bus { gain, .. } => validation::f32_wire_safe(*gain),
        AudioPreviewCommand::Stop { voice, .. } => *voice <= SAFE_WIRE_U64,
        AudioPreviewCommand::BusFlags { .. }
        | AudioPreviewCommand::Music { .. }
        | AudioPreviewCommand::Pause { .. } => true,
    })
}
fn apply(world: &mut EngineWorld, at: u32) -> Result<(), String> {
    {
        let entries = &world
            .resource::<Commands>()
            .ok_or("Missing audio preview commands")?
            .entries;
        let start = entries.partition_point(|c| c.at() < at);
        if start >= entries.len() || entries[start].at() != at {
            return Ok(());
        }
    }
    with_preview_scratch(|batch| {
        batch.clear();
        {
            let entries = &world
                .resource::<Commands>()
                .ok_or("Missing audio preview commands")?
                .entries;
            let start = entries.partition_point(|c| c.at() < at);
            let mut end = start;
            while end < entries.len() && entries[end].at() == at {
                end += 1;
            }
            batch.extend_from_slice(&entries[start..end]);
        }
        for command in batch.iter() {
            match command {
                AudioPreviewCommand::Play { cue, options, .. } => {
                    play_cue(world, MIXER, cue, options.clone())?;
                }
                AudioPreviewCommand::Bus {
                    bus,
                    gain,
                    fade_ticks,
                    ..
                } => set_audio_bus(world, MIXER, bus, *gain, *fade_ticks)?,
                AudioPreviewCommand::BusFlags {
                    bus, mute, solo, ..
                } => set_audio_bus_flags(world, MIXER, bus, *mute, *solo)?,
                AudioPreviewCommand::Music {
                    state,
                    quantize_ticks,
                    fade_ticks,
                    ..
                } => set_music_state(world, MIXER, state, *quantize_ticks, *fade_ticks)?,
                AudioPreviewCommand::Pause { paused, .. } => {
                    set_audio_mixer_paused(world, MIXER, *paused)?
                }
                AudioPreviewCommand::Stop { voice, .. } => stop_audio_voice(world, MIXER, *voice)?,
            }
        }
        Ok(())
    })
}
fn startup(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    apply(world, 0)
}
fn step(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    apply(world, (context.tick + 1) as u32)
}
/// Pure isolated audio experiment. `at:0` runs after mixer initialization;
/// `at:N` runs after N fixed ticks. Pausing audio does not pause this command
/// timeline, so a later command can resume it. No game systems are constructed.
pub fn preview_audio_mixer(
    source: &AudioMixer,
    commands: &[AudioPreviewCommand],
    ticks: u32,
) -> Result<AudioMixerPreview, String> {
    validate_audio_mixer(source)?;
    if ticks > 600
        || commands.len() > 128
        || commands.iter().any(|c| c.at() > ticks)
        || !commands.windows(2).all(|c| c[0].at() <= c[1].at())
    {
        return Err(
            "Audio preview requires <=600 ticks and <=128 time-ordered commands within the preview"
                .into(),
        );
    }
    let mut scene = Scene {
        schema_version: 1,
        id: "a0d10000-0000-4000-8000-000000000000".into(),
        label: "Isolated audio preview".into(),
        entities: BTreeMap::from([(
            MIXER.into(),
            EntityDef {
                label: "Mixer".into(),
                parent: None,
                components: BTreeMap::from([(
                    AUDIO_MIXER.into(),
                    serde_json::to_value(source).map_err(|e| e.to_string())?,
                )]),
            },
        )]),
    };
    if source.cues.values().any(|cue| {
        cue.spatial
            .as_ref()
            .is_some_and(|s| s.occlusion_mask != 0 || s.room_mask != 0 || s.physics.is_some())
    }) {
        scene.entities.insert(
            "a0d10000-0000-4000-8000-000000000002".into(),
            EntityDef {
                label: "Explicit isolated audition listener".into(),
                parent: None,
                components: BTreeMap::from([
                    (AUDIO_LISTENER.into(), json!({})),
                    (
                        engine_model::TRANSFORM.into(),
                        serde_json::to_value(engine_core::Transform::default())
                            .map_err(|e| e.to_string())?,
                    ),
                ]),
            },
        );
    }
    let mut builder = EngineBuilder::new();
    super::register(&mut builder)?;
    builder.add_startup_system(
        SystemDescriptor::new("features.initialize"),
        super::initialize,
    )?;
    builder.add_system(
        SystemDescriptor::new("features.audio_mixer")
            .reads(AUDIO_MIXER)
            .writes(AUDIO_MIXER_STATE),
        super::update,
    )?;
    builder.add_restore_validator(super::validate_world);
    // Auditions deliberately have no level geometry. Preserve the source while
    // exposing this empty provider scope in each resolved physical voice.
    builder.register_extension(
        "audio.preview.physics2d@1",
        json!({"version":1,"scope":"isolated_empty"}),
        AudioPhysics2dQuery {
            sample: |_, _| Ok(None),
            scope: "isolated_empty",
        },
    )?;
    builder.register_extension(
        "audio.preview.physics3d@1",
        json!({"version":1,"scope":"isolated_empty"}),
        AudioPhysics3dQuery {
            sample: |_, _| Ok(None),
            scope: "isolated_empty",
        },
    )?;
    builder.register_resource(
        "audio.preview_commands@1",
        Commands {
            entries: commands.to_vec(),
        },
        |_| Ok(()),
    )?;
    builder.enable_runtime_resource_hash::<Commands>(
        "audio.preview_commands@1",
        commands_wire_eligible,
    )?;
    builder.add_startup_system(
        SystemDescriptor::new("audio.preview.initialize").after("features.initialize"),
        startup,
    )?;
    builder.add_system(
        SystemDescriptor::new("audio.preview.commands").after("features.audio_mixer"),
        step,
    )?;
    let mut run = builder.build(scene, 0)?;
    run.advance(ticks, InputState::default())?;
    let mixer_handle = run
        .world()
        .entity_handle(MIXER)
        .ok_or("Preview mixer entity missing")?;
    let state = run
        .world()
        .get_by_handle::<AudioMixerState>(mixer_handle)
        .ok_or("Preview mixer state missing")?
        .clone();
    let mix = extract_audio_mix(run.world())?.ok_or("Preview mixer projection missing")?;
    Ok(AudioMixerPreview {
        decisions: state.decisions.clone(),
        state,
        mix,
    })
}
