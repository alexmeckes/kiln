//! Deliberately faulty trusted game used to exercise the external debugger watchdog.
//! Never included in production applications. Run scripts/check-debug-workflow.py.
use engine_core::{Component, EngineBuilder, Plugin, SystemDescriptor};
use engine_features::{FeaturesPlugin, SessionContext, request_scene_transition};
use serde::{Deserialize, Serialize};
use serde_json::json;
#[derive(Clone, Serialize, Deserialize)]
struct Counter {
    value: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Progress {
    value: u32,
}
/// Small authored motion pipeline used by debugger repair exercises. Configuration
/// and sampled state share one registered component so ordinary guarded Project
/// operations can inspect and repair it without rebuilding this executable.
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Motion {
    action: String,
    multiplier: i32,
    limit: Option<i32>,
    intent: i32,
    position: i32,
}
fn register_motion(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<Motion>("fixture.motion@1", json!({
        "description":"Input routing, motion integration and optional position limit.",
        "fields":{
            "action":{"type":"string"}, "multiplier":{"type":"integer","minimum":-10,"maximum":10},
            "limit":{"type":"integer_or_null"}, "intent":{"type":"integer"}, "position":{"type":"integer"}
        }
    }), |value| {
        if !matches!(value.action.as_str(), "advance" | "alternate") || !(-10..=10).contains(&value.multiplier)
            || !(-10..=10).contains(&value.intent) || !(-100000..=100000).contains(&value.position)
            || value.limit.is_some_and(|limit| !(-100000..=100000).contains(&limit)) {
            Err("Motion configuration or sampled state is outside the fixture bounds".into())
        } else { Ok(()) }
    })?;
    for action in ["advance", "alternate"] {
        builder.register_action(action, "Fixture logical motion input", 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("fixture.route").writes("fixture.motion@1"),
        |world, context| {
            for id in world.query::<Motion>() {
                let motion = world.get_mut::<Motion>(&id).expect("queried motion");
                motion.intent = if context.input.action(&motion.action) > 0. {
                    1
                } else {
                    0
                };
            }
            Ok(())
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("fixture.integrate")
            .after("fixture.route")
            .writes("fixture.motion@1"),
        |world, _| {
            for id in world.query::<Motion>() {
                let motion = world.get_mut::<Motion>(&id).expect("queried motion");
                motion.position += motion.intent * motion.multiplier;
            }
            Ok(())
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("fixture.constrain")
            .after("fixture.integrate")
            .writes("fixture.motion@1"),
        |world, _| {
            for id in world.query::<Motion>() {
                let motion = world.get_mut::<Motion>(&id).expect("queried motion");
                if let Some(limit) = motion.limit {
                    motion.position = motion.position.min(limit);
                }
            }
            Ok(())
        },
    )?;
    Ok(())
}
fn application() -> Result<EngineBuilder, String> {
    if std::env::var("ENGINE_DEBUG_FACTORY_FAULT").as_deref() == Ok("hang") {
        if let Ok(path) = std::env::var("ENGINE_DEBUG_FACTORY_ENTERED") {
            std::fs::write(path, b"factory entered").expect("fixture marker");
        }
        loop {
            std::thread::park();
        }
    }
    let mut builder = EngineBuilder::new();
    FeaturesPlugin.build(&mut builder)?;
    register_motion(&mut builder)?;
    // An authoring-only declaration deliberately has no typed runtime codec.
    // The public debugger must reject its selector before admitting a mutation.
    builder.model_registry_mut().register_raw(
        "fixture.authored@1",
        json!({"fields":{}}),
        |_, _| Vec::new(),
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator("fixture.pin", |_| {
            if std::env::var("ENGINE_DEBUG_PIN_FAULT").as_deref() == Ok("hang") {
                if let Ok(path) = std::env::var("ENGINE_DEBUG_PIN_ENTERED") {
                    std::fs::write(path, b"validator entered").expect("fixture marker");
                }
                loop {
                    std::hint::spin_loop();
                }
            }
            Vec::new()
        })?;
    builder.register_session_resource(
        "fixture.progress@1",
        Progress { value: 0 },
        |_: &Progress| Ok(()),
    )?;
    builder.add_startup_system(SystemDescriptor::new("fixture.startup"), |world, _| {
        if let Ok(path) = std::env::var("ENGINE_DEBUG_STARTUPS") {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| e.to_string())?;
            writeln!(file, "{}", world.scene_id()).map_err(|e| e.to_string())?;
        }
        if world
            .resource::<SessionContext>()
            .is_some_and(|context| context.entry_transition.is_some())
        {
            match std::env::var("ENGINE_DEBUG_DESTINATION_FAULT").as_deref() {
                Ok("fail") => return Err("destination startup refused".into()),
                Ok("panic") => panic!("destination startup panic"),
                Ok("hang") => loop {
                    std::hint::spin_loop();
                },
                _ => {}
            }
        }
        Ok(())
    })?;
    builder.register_resource(
        "fixture.counter@1",
        Counter {
            value: std::env::var("ENGINE_DEBUG_FIXTURE_INITIAL")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        },
        |_: &Counter| Ok(()),
    )?;
    for name in [
        "hang",
        "panic",
        "fail",
        "damage",
        "large_failure",
        "slow",
        "travel",
    ] {
        builder.register_action(name, &format!("Test-only {name} fault"), 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("fixture.damage").writes("fixture.counter@1"),
        |world, context| {
            if context.input.action("slow") > 0. {
                if let Ok(path) = std::env::var("ENGINE_DEBUG_FIXTURE_COUNTER") {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .map_err(|e| e.to_string())?;
                    file.write_all(b"slow\n").map_err(|e| e.to_string())?;
                }
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            if context.input.action("large_failure") > 0. {
                if let Ok(path) = std::env::var("ENGINE_DEBUG_FIXTURE_COUNTER") {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .map_err(|e| e.to_string())?;
                    file.write_all(b"attempt\n").map_err(|e| e.to_string())?;
                }
                return Err("Deliberately oversized callback diagnostic. ".repeat(5000));
            }
            if context.input.action("hang") > 0. {
                loop {
                    std::hint::spin_loop();
                }
            }
            assert!(
                context.input.action("panic") <= 0.,
                "intentional fixture panic"
            );
            if context.input.action("fail") > 0. {
                return Err("intentional system failure".into());
            }
            if context.input.action("travel") > 0. {
                world.resource_mut::<Counter>().unwrap().value += 1;
                // The session-scoped counter survives the destination's fresh scene state.
                world.resource_mut::<Progress>().unwrap().value += 1;
                let context = world
                    .resource::<SessionContext>()
                    .ok_or("missing session context")?;
                let edge = if context.transition_sequence % 2 == 0 {
                    "71000000-0000-4000-8000-000000000003"
                } else {
                    "71000000-0000-4000-8000-000000000004"
                };
                request_scene_transition(world, edge)?;
                world.emit(
                    "travel",
                    "",
                    None,
                    "Fixture requested a campaign transition",
                );
            }
            if context.input.action("damage") > 0. {
                world.resource_mut::<Counter>().unwrap().value += 2;
                world.emit("damage", "", None, "Applied2 damage; fixture expected1");
            }
            Ok(())
        },
    )?;
    Ok(builder)
}
fn main() {
    engine_cli::main_entry_with_application(application);
}
