//! Shared sequence/effect proof. Rust owns every cue, clock and history sample;
//! browser code consumes these observations and independent pixel expectations.
use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::{
    FeaturesPlugin, SequenceCueKind, SequenceSeekCues, SequenceState, SequenceTrailControl,
    TrailState, extract_trails, last_sequence_cues, pause_sequence, play_sequence_section,
    seek_sequence,
};
use engine_model::Scene;
use serde_json::{Value, json};

pub const EMITTER: &str = "c8900000-0000-4000-8000-000000000001";
pub const OWNER: &str = "c8900000-0000-4000-8000-000000000002";
const OTHER_EMITTER: &str = "c8900000-0000-4000-8000-000000000003";
const OTHER_OWNER: &str = "c8900000-0000-4000-8000-000000000004";
const AMBIENT_EMITTER: &str = "c8900000-0000-4000-8000-000000000005";
const END: u32 = 76;

fn require(condition: bool, message: &str) -> Result<(), String> {
    condition.then_some(()).ok_or_else(|| message.into())
}

fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}

fn transform(point: [f32; 3]) -> Value {
    json!({"translation":point,"rotation":[0,0,0,1],"scale":[1,1,1]})
}

fn cue(tick: u32, control: SequenceTrailControl) -> Value {
    json!({"tick":tick,"action":SequenceCueKind::Trail {entity_id:EMITTER.into(),control}})
}

pub fn scene() -> Scene {
    let dormant = json!({
        "autoplay":true,"dimension":"xy","capacity":8,"lifetime_ticks":14
    });
    serde_json::from_value(json!({
        "schema_version":1,"id":"c8900000-0000-4000-8000-000000000000",
        "label":"Sequence-controlled trail contract","entities":{
            EMITTER:{"label":"Controlled ribbon","parent":null,"components":{
                "engine.transform3d@1":transform([-4.,0.,0.]),
                "engine.trail_emitter@1":{
                    "autoplay":false,"dimension":"xy","capacity":64,"lifetime_ticks":14,
                    "min_distance":0,"break_distance":10,
                    "width":[{"time":0,"value":0.5},{"time":1,"value":0.5}],
                    "color":[{"time":0,"value":[0,0,1,1]},{"time":1,"value":[0,0,1,1]}]
                }
            }},
            OWNER:{"label":"Selected timeline","parent":null,"components":{
                "engine.sequence@1":{
                    "duration_ticks":END,"autoplay":true,
                    "sections":{"reentry":{"start_tick":40,"end_tick":END}},
                    "tracks":[{"target":{"entity_id":EMITTER,"property":"transform.translation"},
                        "keys":[{"tick":0,"value":{"type":"vec3","value":[-4,0,0]}},
                                {"tick":64,"value":{"type":"vec3","value":[4,0,0]}}]}],
                    "cues":[
                        cue(0,SequenceTrailControl::Play),
                        cue(8,SequenceTrailControl::Pause),
                        cue(14,SequenceTrailControl::Play),
                        cue(20,SequenceTrailControl::Break),
                        cue(24,SequenceTrailControl::Stop),
                        cue(40,SequenceTrailControl::Restart),
                        cue(48,SequenceTrailControl::Pause),
                        cue(52,SequenceTrailControl::Play),
                        cue(60,SequenceTrailControl::Stop)
                    ]
                }
            }},
            OTHER_EMITTER:{"label":"Other sequence recipient","parent":null,"components":{
                "engine.transform3d@1":transform([0.,3.,0.]),"engine.trail_emitter@1":dormant
            }},
            OTHER_OWNER:{"label":"Unselected timeline","parent":null,"components":{
                "engine.sequence@1":{"duration_ticks":END,"cues":[{
                    "tick":0,"action":{"kind":"trail","entity_id":OTHER_EMITTER,"control":"play"}
                }]}
            }},
            AMBIENT_EMITTER:{"label":"Unreferenced ambient","parent":null,"components":{
                "engine.transform3d@1":transform([0.,-3.,0.]),"engine.trail_emitter@1":dormant
            }}
        }
    }))
    .expect("Static sequence/trail fixture")
}

/// This portable subset also compares a feature-only native fixture to the
/// bundled game factory without discarding either factory's full saved state.
pub fn observation(run: &Engine) -> Result<Value, String> {
    let world = run.world();
    Ok(json!({
        "tick":run.tick(),
        "trail":world.get::<TrailState>(EMITTER),
        "sequence":world.get::<SequenceState>(OWNER),
        "cues":last_sequence_cues(world),
        "strips":extract_trails(world)?,
        "other_trail":world.get::<TrailState>(OTHER_EMITTER),
        "ambient_trail":world.get::<TrailState>(AMBIENT_EMITTER)
    }))
}

fn frame(run: &Engine) -> Result<Value, String> {
    Ok(json!({
        "snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,
        "observation":observation(run)?
    }))
}

fn checkpoint_continuation(mut run: Engine, ticks: u32) -> Result<Value, String> {
    let before = frame(&run)?;
    let mut restored = run.restored_candidate(run.checkpoint()?)?;
    require(
        frame(&restored)? == before,
        "Trail sequence restore changed its initial frame",
    )?;
    let mut frames = Vec::new();
    for _ in 0..ticks {
        run.step(InputState::default())?;
        restored.step(InputState::default())?;
        let expected = frame(&run)?;
        require(
            frame(&restored)? == expected,
            "Trail sequence saved continuation diverged",
        )?;
        frames.push(expected);
    }
    Ok(json!({"before":before,"frames":frames,"exact":true}))
}

fn at_tick(tick: u32) -> Result<Engine, String> {
    let mut run = builder()?.build(scene(), 17)?;
    run.advance(tick, InputState::default())?;
    Ok(run)
}

fn preview(tick: u32) -> Result<Engine, String> {
    engine_features::sequence_preview::preview_sequence(builder()?, scene(), OWNER, tick, 17)
}

fn assert_isolated(run: &Engine) -> Result<(), String> {
    for id in [OTHER_EMITTER, AMBIENT_EMITTER] {
        let state = run
            .world()
            .get::<TrailState>(id)
            .ok_or("Missing preview trail state")?;
        require(
            !state.playing && state.elapsed_ticks == 0 && state.points.is_empty(),
            "Sequence preview advanced an unselected trail",
        )?;
    }
    require(
        run.world()
            .get::<SequenceState>(OTHER_OWNER)
            .is_some_and(|state| {
                !state.playing && state.position_ticks == 0 && state.delivered_cues == 0
            }),
        "Sequence preview delivered an unselected owner's cues",
    )
}

fn probes(tick: u32) -> Vec<Value> {
    // These world points are independent authored expectations, not a second
    // simulation. Motion is 0.125 m/tick; the ribbon is a constant opaque blue.
    match tick {
        0 | 1 => vec![json!({"position":[-3.5,0,0],"visible":false})],
        7 | 8 => vec![json!({"position":[-3.5,0,0],"visible":true})],
        13 => vec![
            json!({"position":[-3.5,0,0],"visible":true}),
            json!({"position":[-2.5,0,0],"visible":false}),
        ],
        19 => vec![json!({"position":[-2,0,0],"visible":true})],
        23 => vec![
            json!({"position":[-1.5625,0,0],"visible":false}),
            json!({"position":[-1.3125,0,0],"visible":true}),
        ],
        24 => vec![json!({"position":[-1.3125,0,0],"visible":true})],
        38 | 40 => vec![json!({"position":[-1.3125,0,0],"visible":false})],
        46 | 48 | 51 => vec![
            json!({"position":[1.25,0,0],"visible":true}),
            json!({"position":[-1.3125,0,0],"visible":false}),
        ],
        56 | 60 => vec![json!({"position":[2.75,0,0],"visible":true})],
        76 => vec![json!({"position":[2.75,0,0],"visible":false})],
        _ => Vec::new(),
    }
}

/// The browser runs both real ordinary playback and detached sequence preview.
/// Every phase carries exact Rust state plus independent visible/clear probes.
pub fn browser_fixture() -> Result<Value, String> {
    let source = scene();
    let original = serde_json::to_value(&source).map_err(|error| error.to_string())?;
    let mut cases = Vec::new();
    for ticks in [0, 1, 7, 8, 13, 19, 23, 24, 38, 40, 46, 48, 51, 56, 60, 76] {
        let live = at_tick(ticks)?;
        let isolated = preview(ticks)?;
        assert_isolated(&isolated)?;
        require(
            live.world().get::<TrailState>(EMITTER) == isolated.world().get::<TrailState>(EMITTER),
            "Isolated sequence changed selected trail playback",
        )?;
        cases.push(json!({"ticks":ticks,"live":observation(&live)?,
            "preview":observation(&isolated)?,"probes":probes(ticks)}));
    }
    require(
        serde_json::to_value(&source).map_err(|error| error.to_string())? == original,
        "Sequence preview mutated authored source",
    )?;
    Ok(json!({"scene":source,"emitter":EMITTER,"owner":OWNER,
        "other_emitter":OTHER_EMITTER,"ambient_emitter":AMBIENT_EMITTER,
        "cases":cases,"saves":[{"start":0,"end":7},{"start":13,"end":23},
            {"start":24,"end":38},{"start":48,"end":60}],"end_tick":END}))
}

pub fn report() -> Result<Value, String> {
    let browser = browser_fixture()?;
    let mut run = at_tick(0)?;
    let mut frames = vec![frame(&run)?];
    let mut delivered = Vec::new();
    for _ in 0..END {
        run.step(InputState::default())?;
        if let Some(cues) = last_sequence_cues(run.world())
            && cues.tick + 1 == run.tick()
        {
            delivered.extend(
                cues.deliveries
                    .iter()
                    .filter(|cue| cue.owner == OWNER)
                    .cloned(),
            );
        }
        frames.push(frame(&run)?);
    }
    let controls: Vec<_> = delivered
        .iter()
        .filter_map(|cue| match cue.action {
            SequenceCueKind::Trail { control, .. } => Some(control),
            _ => None,
        })
        .collect();
    require(
        controls
            == vec![
                SequenceTrailControl::Play,
                SequenceTrailControl::Pause,
                SequenceTrailControl::Play,
                SequenceTrailControl::Break,
                SequenceTrailControl::Stop,
                SequenceTrailControl::Restart,
                SequenceTrailControl::Pause,
                SequenceTrailControl::Play,
                SequenceTrailControl::Stop,
            ],
        "Sequence trail cue order changed",
    )?;
    require(
        run.world().get::<TrailState>(EMITTER).is_some_and(|state| {
            state.generation == 1 && state.points.is_empty() && !state.emitting
        }),
        "Restart generation or final drain changed",
    )?;

    let pending_entry = checkpoint_continuation(at_tick(0)?, 7)?;
    let paused = checkpoint_continuation(at_tick(13)?, 10)?;
    let draining = checkpoint_continuation(at_tick(24)?, 14)?;
    let preview_saved = checkpoint_continuation(preview(13)?, 10)?;
    let mut reentry = at_tick(24)?;
    reentry =
        reentry.edited_candidate(|world| play_sequence_section(world, OWNER, Some("reentry")))?;
    require(
        reentry
            .world()
            .get::<SequenceState>(OWNER)
            .is_some_and(|state| state.entry_pending),
        "Section did not retain a pending restart entry cue",
    )?;
    let section_entry = checkpoint_continuation(reentry, 7)?;

    let mut scrub = at_tick(7)?;
    let retained = scrub.world().get::<TrailState>(EMITTER).cloned();
    let receipts = last_sequence_cues(scrub.world()).cloned();
    scrub = scrub.edited_candidate(|world| {
        pause_sequence(world, OWNER)?;
        seek_sequence(world, OWNER, 23, SequenceSeekCues::Suppress)
    })?;
    require(
        scrub.world().get::<TrailState>(EMITTER) == retained.as_ref()
            && last_sequence_cues(scrub.world()) == receipts.as_ref(),
        "Suppressed seek dispatched a trail control",
    )?;
    let suppressed = frame(&scrub)?;
    scrub = scrub
        .edited_candidate(|world| seek_sequence(world, OWNER, 7, SequenceSeekCues::Suppress))?;
    scrub = scrub.edited_candidate(|world| {
        seek_sequence(world, OWNER, 24, SequenceSeekCues::DeliverForward)
    })?;
    let seek_controls: Vec<_> = last_sequence_cues(scrub.world())
        .ok_or("Missing seek cue receipts")?
        .deliveries
        .iter()
        .filter_map(|cue| match cue.action {
            SequenceCueKind::Trail { control, .. } if cue.owner == OWNER => Some(control),
            _ => None,
        })
        .collect();
    require(
        seek_controls
            == vec![
                SequenceTrailControl::Pause,
                SequenceTrailControl::Play,
                SequenceTrailControl::Break,
                SequenceTrailControl::Stop,
            ],
        "Forward seek trail order changed",
    )?;
    require(
        scrub
            .world()
            .get::<TrailState>(EMITTER)
            .is_some_and(|state| {
                state.playing
                    && !state.emitting
                    && state.elapsed_ticks == retained.as_ref().unwrap().elapsed_ticks
                    && state.points == retained.as_ref().unwrap().points
            }),
        "Forward seek sampled or aged trail history",
    )?;
    let forward_seek = frame(&scrub)?;

    // Multiple controls at one cue tick must retain authored order, including
    // restart generations. Controls never create their own history samples.
    let ordered_controls = [
        SequenceTrailControl::Restart,
        SequenceTrailControl::Pause,
        SequenceTrailControl::Play,
        SequenceTrailControl::Break,
        SequenceTrailControl::Stop,
        SequenceTrailControl::Restart,
        SequenceTrailControl::Pause,
        SequenceTrailControl::Play,
    ];
    let mut ordered_source = scene();
    ordered_source
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut("engine.sequence@1")
        .unwrap()["cues"] = json!(
        ordered_controls
            .into_iter()
            .map(|control| cue(0, control))
            .collect::<Vec<_>>()
    );
    let mut ordered = builder()?.build(ordered_source, 17)?;
    ordered.step(InputState::default())?;
    let actual_order: Vec<_> = last_sequence_cues(ordered.world())
        .ok_or("Missing ordered trail receipts")?
        .deliveries
        .iter()
        .filter_map(|cue| match cue.action {
            SequenceCueKind::Trail { control, .. } if cue.owner == OWNER => Some(control),
            _ => None,
        })
        .collect();
    require(
        actual_order == ordered_controls
            && ordered
                .world()
                .get::<TrailState>(EMITTER)
                .is_some_and(|state| {
                    state.generation == 2
                        && state.playing
                        && state.emitting
                        && state.points.len() == 1
                        && state.recorded == 1
                        && state.elapsed_ticks == 1
                }),
        "Same-tick control order, generation or sampling changed",
    )?;
    let same_tick_order = frame(&ordered)?;

    let stale_scene = at_tick(7)?.world().scene()?;
    let stale_error =
        engine_features::sequence_preview::preview_sequence(builder()?, stale_scene, OWNER, 0, 17)
            .err()
            .ok_or("Preview accepted retained trail clocks")?;
    require(
        stale_error.contains("retained nonzero trail clocks"),
        "Preview rejected stale history for an unrelated reason",
    )?;
    Ok(
        json!({"frames":frames,"delivered":delivered,"pending_entry":pending_entry,
        "paused":paused,"draining":draining,"preview_saved":preview_saved,
        "section_entry":section_entry,"suppressed":suppressed,"forward_seek":forward_seek,
        "same_tick_order":same_tick_order,
        "retained_clock_rejection":stale_error,"browser_fixture":browser,
        "checkpoint_roundtrip":true,"all_five_controls":true}),
    )
}
