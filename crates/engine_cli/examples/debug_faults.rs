//! Deliberately faulty trusted game used to exercise the external debugger watchdog.
//! Never included in production applications. Run scripts/check-debug-workflow.py.
use engine_core::{EngineBuilder, SystemDescriptor};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
struct Counter {
    value: u32,
}
fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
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
    for name in ["hang", "panic", "fail", "damage", "large_failure", "slow"] {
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
    engine_runtime::install_application(application).unwrap();
    engine_cli::main_entry();
}
