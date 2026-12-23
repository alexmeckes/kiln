//! A small game with a durable progress contract, as a scene and as a two-scene world. The
//! example plays it in the real desktop player and the unit tests launch it in process.
//! `set_schema` selects an older or newer release of the same game.
#![allow(dead_code)]
use engine_core::{
    EngineBuilder, EngineWorld, SystemDescriptor,
    progress::{ProgressContract, ProgressResources},
};
use engine_model::Scene;
use engine_runtime::session::{WorldBundle, WorldSession};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap, path::Path};

pub const APP: &str = "com.engine.native-progress";
pub const GAME: &str = "games.native-progress";
pub const RECORD: &str = "demo.record@1";
pub const RUN: &str = "demo.run@1";
pub const CRASHING_RUNS: u32 = 14;
const MAIN: &str = "cd000000-0000-4000-8000-000000000001";
const LEVEL: &str = "cd000000-0000-4000-8000-000000000002";
const OUT: &str = "cd000000-0000-4000-8000-000000000003";
const WORLD_ENTITY: &str = "cd000000-0000-4000-8000-000000000004";
const CUBE: &str = "cd000000-0000-4000-8000-000000000005";
const LABEL: &str = "cd000000-0000-4000-8000-000000000006";

/// What outlives the process. Release 1 saved `runs` only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub runs: u32,
    pub best: u32,
}
/// The current run, lost at exit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub score: u32,
    pub runs_at_startup: u32,
}

/// What startup does with the record it finds.
#[derive(Clone, Copy, PartialEq)]
pub enum Startup {
    Keep,
    Reset,
    Panic,
}

thread_local! {
    static STARTUP: Cell<Startup> = const { Cell::new(Startup::Keep) };
    static SCHEMA: Cell<u32> = const { Cell::new(2) };
    static CONTRACT: Cell<bool> = const { Cell::new(true) };
}
/// The release this thread's factory builds: 1, 2 or 3.
pub fn set_schema(version: u32) {
    SCHEMA.set(version);
}
pub fn set_contract(registered: bool) {
    CONTRACT.set(registered);
}

pub fn set_startup(startup: Startup) {
    STARTUP.set(startup);
}

fn validate(record: &Record) -> Result<(), String> {
    if record.best <= 1000 && record.runs <= 1000 {
        Ok(())
    } else {
        Err("The record exceeds its bounds".into())
    }
}
fn capture(world: &EngineWorld) -> Result<Record, String> {
    world
        .resource::<Record>()
        .cloned()
        .ok_or("Missing record".into())
}
fn resume(record: &Record) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(RECORD, record.clone())?;
    Ok(resources)
}
fn validate_v1(data: &Value) -> Result<(), String> {
    match data["runs"].as_u64() {
        Some(runs) if runs <= 1000 && data.as_object().is_some_and(|v| v.len() == 1) => Ok(()),
        _ => Err("Release 1 saved bounded runs only".into()),
    }
}
/// A release 1 record of 13 runs has no migration, so that a failing one can be tested.
fn migrate_v1(data: Value) -> Result<Value, String> {
    if data["runs"] == 13 {
        return Err("release 1 record 13 cannot be migrated".into());
    }
    Ok(json!({"runs":data["runs"],"best":0}))
}
fn contract() -> Result<ProgressContract, String> {
    let schema = |version| json!({"type":"object","version":version});
    if SCHEMA.get() == 1 {
        return ProgressContract::new::<Value>(
            GAME,
            1,
            schema(1),
            validate_v1,
            |world| Ok(json!({"runs":capture(world)?.runs})),
            |data| {
                resume(&Record {
                    runs: data["runs"].as_u64().unwrap_or_default() as u32,
                    best: 0,
                })
            },
        );
    }
    let mut contract = ProgressContract::new::<Record>(
        GAME,
        SCHEMA.get(),
        schema(SCHEMA.get()),
        validate,
        capture,
        resume,
    )?;
    contract.add_migration(1, schema(1), validate_v1, migrate_v1)?;
    if SCHEMA.get() == 3 {
        contract.add_migration(2, schema(2), |_| Ok(()), Ok)?;
    }
    Ok(contract)
}

pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("pause")?;
    for action in ["score", "finish", "save", "travel"] {
        builder.register_action(action, action, 0., 1.)?;
    }
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.register_session_resource(RECORD, Record::default(), validate)?;
    builder.register_session_resource(RUN, Run::default(), |_| Ok(()))?;
    if CONTRACT.get() {
        builder.register_progress(contract()?)?;
    }
    builder.add_startup_system(SystemDescriptor::new("demo.start"), |world, _| {
        match STARTUP.get() {
            Startup::Keep => {}
            Startup::Reset => {
                *world.resource_mut::<Record>().ok_or("Missing record")? = Record::default();
            }
            Startup::Panic if capture(world)?.runs > 0 => panic!("startup cannot take a record"),
            Startup::Panic => {}
        }
        let runs = capture(world)?.runs;
        world
            .resource_mut::<Run>()
            .ok_or("Missing run")?
            .runs_at_startup = runs;
        Ok(())
    })?;
    builder.add_system(
        SystemDescriptor::new("demo.play").before("features.ui"),
        |world, tick| {
            // A launch with this many runs ends in its first tick, for a proof of the way out.
            if tick.tick == 0 && capture(world)?.runs == CRASHING_RUNS {
                panic!("a record of {CRASHING_RUNS} runs breaks the first tick");
            }
            let pressed = |action| tick.input.action(action) > 0.5;
            if pressed("score") {
                world.resource_mut::<Run>().ok_or("Missing run")?.score += 1;
            }
            if pressed("finish") {
                let score =
                    std::mem::take(&mut world.resource_mut::<Run>().ok_or("Missing run")?.score);
                let record = world.resource_mut::<Record>().ok_or("Missing record")?;
                record.runs += 1;
                if SCHEMA.get() > 1 {
                    record.best = record.best.max(score);
                }
                world.emit("host.save_progress", CUBE, None, "");
            }
            if pressed("save") {
                world.emit("host.save_progress", CUBE, None, "");
                world.emit(
                    "host.save_progress",
                    CUBE,
                    None,
                    r#"{"label":"Asked twice"}"#,
                );
            }
            if pressed("travel") {
                engine_features::request_scene_transition(world, OUT)?;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}

fn scene_with(id: &str, extra: Option<(&str, Value)>) -> Scene {
    let mut entities = json!({
        CUBE:{"label":"Cube","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0.5,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.shape@1":{"kind":"box","color":[0.2,0.7,0.9]},
            "engine.input_map@1":{"bindings":[
                {"kind":"keyboard","code":"KeyS","action":"score","value":1},
                {"kind":"keyboard","code":"KeyF","action":"finish","value":1}
            ]}
        }},
        LABEL:{"label":"Record","parent":null,"components":{"engine.ui@1":{
            "text":"","rect":[20,20,280,48],"font_size":28,"background":[0.04,0.05,0.09,0.9],
            "binding":{"resource":RECORD,"pointer":"/runs","format":"Runs finished: {value}"}
        }}}
    });
    if let Some((id, entity)) = extra {
        entities[id] = entity;
    }
    serde_json::from_value(
        json!({"schema_version":1,"id":id,"label":"Progress demo","entities":entities}),
    )
    .expect("fixture scene")
}
pub fn scene() -> Scene {
    scene_with(MAIN, None)
}
pub fn world() -> WorldBundle {
    let definition = json!({"label":"World","parent":null,"components":{"engine.world@1":{
        "entry_scene":MAIN,
        "scenes":{MAIN:{"path":"scenes/main.scene.json"},LEVEL:{"path":"scenes/level.scene.json"}},
        "transitions":{OUT:{"label":"Enter level","from":MAIN,"to":LEVEL}}
    }}});
    WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: MAIN.into(),
        scenes: BTreeMap::from([
            (
                MAIN.into(),
                scene_with(MAIN, Some((WORLD_ENTITY, definition))),
            ),
            (LEVEL.into(), scene_with(LEVEL, None)),
        ]),
    }
}

fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
/// A native content package of this thread's release.
pub fn write_package(root: &Path, as_world: bool) -> Result<(), Box<dyn std::error::Error>> {
    let player = root.join("player");
    std::fs::create_dir_all(&player)?;
    let (entry, content, catalog) = if as_world {
        let session = WorldSession::from_builder(world(), 1, application()?)?;
        let catalog = session.active().engine().catalog();
        ("world", serde_json::to_vec(&world())?, catalog)
    } else {
        let simulation = engine_runtime::Simulation::from_builder(application()?, scene(), 1)?;
        (
            "scene",
            serde_json::to_vec(&scene())?,
            simulation.engine().catalog(),
        )
    };
    let mut files = vec![
        (format!("{entry}.json"), content),
        ("assets.index.json".to_owned(), b"[]".to_vec()),
        (
            "export-manifest.json".to_owned(),
            serde_json::to_vec(&json!({"format_version":1,"package_kind":"native_content",
                "entry_kind":entry,"game_module_bindings":{"catalog":catalog}}))?,
        ),
    ];
    if as_world {
        // A world export carries its entry scene beside the world.
        files.push(("scene.json".into(), serde_json::to_vec(&scene())?));
    }
    let mut payloads = Vec::new();
    for (path, bytes) in &files {
        std::fs::write(player.join(path), bytes)?;
        payloads.push(json!({"path":path,"bytes":bytes.len(),"sha256":hash(bytes)}));
    }
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":APP,
            "app_name":"Native progress fixture","app_version":"1.0.0","backend":"native",
            "width":640,"height":360,"payloads":payloads}))?,
    )?;
    Ok(())
}
