//! Run with `cargo run -p engine_core --example motion_plugin`.
//! The same exported function compiles to Wasm with no DOM or game dependency.
#[path = "support/motion.rs"]
mod motion;
use engine_core::{EngineBuilder, InputState, SystemWatchConfig, SystemWatchSelector};

fn watch_config() -> SystemWatchConfig {
    SystemWatchConfig {
        selectors: vec![
            SystemWatchSelector::Component {
                entity: "f0000000-0000-4000-8000-000000000002".into(),
                component: "engine.transform3d@1".into(),
                pointer: "/translation/0".into(),
            },
            SystemWatchSelector::Resource {
                resource: "demo.motion_stats@1".into(),
                pointer: "/steps".into(),
            },
        ],
        max_value_bytes: 4096,
        max_trace_bytes: 16384,
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_motion_demo(ticks: u32) -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(motion::MotionPlugin)?;
        let scene = motion::scene(&builder)?;
        let mut plain = builder.clone().build(scene.clone(), 7)?;
        let mut engine = builder.build(scene, 7)?;
        let watched_ticks = ticks.min(3);
        let config = watch_config();
        let mut watched = Vec::new();
        for _ in 0..watched_ticks {
            let (result, trace) = engine.step_watched(InputState::default(), &config);
            result?;
            watched.push(trace);
        }
        engine.advance(ticks - watched_ticks, InputState::default())?;
        plain.advance(ticks, InputState::default())?;
        let checkpoint = engine.checkpoint()?;
        if plain.checkpoint()? != checkpoint {
            return Err("Watched stepping changed the complete checkpoint".into());
        }
        let expected = engine.snapshot()?;
        engine.advance(3, InputState::default())?;
        engine.restore(checkpoint.clone())?;
        if engine.snapshot()? != expected {
            return Err("Checkpoint continuation changed state".into());
        }
        Ok(
            serde_json::json!({"catalog":engine.catalog(),"snapshot":expected,"checkpoint":checkpoint,"watched":watched,"watch_config":config,"checkpoint_roundtrip":true,"watched_checkpoint_equal":true}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().any(|arg| arg == "--watch-benchmark") {
        benchmark_watch();
        return;
    }
    println!("{}", run_motion_demo(120));
}

/// A bounded host measurement of step calls, excluding checkpoint/hash work.
#[cfg(not(target_arch = "wasm32"))]
fn benchmark_watch() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut plain = builder.clone().build(scene.clone(), 7).unwrap();
    let mut events = builder.clone().build(scene.clone(), 7).unwrap();
    let mut watched = builder.build(scene, 7).unwrap();
    let config = watch_config();
    let ticks = 5000;
    let start = std::time::Instant::now();
    for _ in 0..ticks {
        plain.step(InputState::default()).unwrap();
    }
    let plain_ms = start.elapsed().as_secs_f64() * 1000.;
    let start = std::time::Instant::now();
    for _ in 0..ticks {
        events.step_traced(InputState::default()).0.unwrap();
    }
    let events_ms = start.elapsed().as_secs_f64() * 1000.;
    let start = std::time::Instant::now();
    for _ in 0..ticks {
        watched
            .step_watched(InputState::default(), &config)
            .0
            .unwrap();
    }
    let watched_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!(plain.checkpoint().unwrap(), watched.checkpoint().unwrap());
    assert_eq!(plain.checkpoint().unwrap(), events.checkpoint().unwrap());
    println!(
        "{}",
        serde_json::json!({"ticks":ticks,"selectors":config.selectors.len(),"plain_ms":plain_ms,"event_trace_ms":events_ms,"watched_ms":watched_ms,"checkpoints_equal":true,"scope":"debug-profile fixed-tick step wall time; excludes snapshots/checkpoints; one local sample"})
    );
}
