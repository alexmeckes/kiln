//! Measures what hosting the simulation in Wasm costs on this machine.
//!
//! ```sh
//! cargo run -p engine_sim_host --release --example sim_module_overhead -- \
//!   MODULE.wasm examples/physics.scene.json 600
//! ```
//!
//! Prints one JSON object. Both sides run the same scene, seed and neutral input,
//! and the run fails if their final state hashes differ, so a timing is never
//! reported for a simulation that diverged.
use engine_core::InputState;
use engine_runtime::Simulation;
use engine_sim_host::WasmSimulation;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(module), Some(scene)) = (args.next(), args.next()) else {
        return Err("usage: sim_module_overhead MODULE.wasm SCENE.json [TICKS]".into());
    };
    let ticks: u32 = args.next().map_or(Ok(600), |value| value.parse())?;
    let wasm = std::fs::read(&module)?;
    let text = std::fs::read_to_string(&scene)?;
    let input = InputState::default();

    let mut native = Simulation::from_json(&text, 1, false)?;
    let started = Instant::now();
    for _ in 0..ticks {
        native.engine_mut().step(input.clone())?;
    }
    let native_ms = started.elapsed().as_secs_f64() * 1000.0;

    let started = Instant::now();
    let mut hosted = WasmSimulation::load(&wasm)?;
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    hosted.create(&text, 1)?;
    let create_ms = started.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    for _ in 0..ticks {
        hosted.step(&input)?;
    }
    let hosted_ms = started.elapsed().as_secs_f64() * 1000.0;

    let expected = native.engine().state_hash()?;
    let actual = hosted.state_hash()?;
    if actual != expected {
        return Err(format!("state diverged: native {expected}, module {actual}").into());
    }
    let started = Instant::now();
    let checkpoint = serde_json::to_vec(&hosted.checkpoint()?)?;
    let checkpoint_ms = started.elapsed().as_secs_f64() * 1000.0;

    println!(
        "{}",
        serde_json::json!({
            "scene": scene,
            "ticks": ticks,
            "state_hash": expected,
            "module_bytes": wasm.len(),
            "module_memory_bytes": hosted.memory_bytes(),
            "native_ms_per_tick": native_ms / f64::from(ticks),
            "module_ms_per_tick": hosted_ms / f64::from(ticks),
            "slowdown": hosted_ms / native_ms,
            "module_load_ms": load_ms,
            "module_create_ms": create_ms,
            "checkpoint_bytes": checkpoint.len(),
            "checkpoint_ms": checkpoint_ms,
            "runtime": "wasmi interpreter",
        })
    );
    Ok(())
}
