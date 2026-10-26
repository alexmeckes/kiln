//! Native release CPU measurements of the exact conformance fixture.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/composition_scaling.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::{InputState, canonical_hash};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
fn stage(tick: usize) -> &'static str {
    match tick {
        1 => "spawn",
        2..=32 => "all_actors",
        33 => "queue_destruction",
        34 => "destruction",
        _ => "survivors",
    }
}
fn execute(
    count: usize,
    mode: &str,
    reference: Option<&[Value]>,
) -> Result<(Value, Vec<Value>), String> {
    let started = Instant::now();
    let mut run = fixture::engine(count)?;
    let startup_ms = started.elapsed().as_secs_f64() * 1000.;
    let mut observations = Vec::with_capacity(fixture::TICKS);
    let mut ticks = Vec::with_capacity(fixture::TICKS);
    let mut series: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for tick in 1..=fixture::TICKS {
        let sample = match mode {
            "elapsed" => {
                let started = Instant::now();
                let result = run.step(InputState::default());
                let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
                result?;
                json!({"elapsed_ms":elapsed_ms})
            }
            "allocation" => {
                let (result, calls, bytes) =
                    allocation_counter::measure(|| run.step(InputState::default()));
                result?;
                json!({"allocation_calls":calls,"requested_allocation_bytes":bytes})
            }
            "profile" => {
                let epoch = Instant::now();
                let (result, profile) = run.step_profiled(InputState::default(), &mut || {
                    epoch.elapsed().as_secs_f64() * 1000.
                });
                result?;
                if !profile.clock_valid || profile.fault.is_some() {
                    return Err("Invalid profile".into());
                }
                for item in &profile.phases {
                    series
                        .entry(format!("phase.{}", item.name))
                        .or_default()
                        .push(item.duration_ms);
                }
                for item in &profile.systems {
                    series
                        .entry(format!("system.{}", item.name))
                        .or_default()
                        .push(item.duration_ms);
                }
                series
                    .entry("tick.total".into())
                    .or_default()
                    .push(profile.total_ms);
                json!({"profile":profile})
            }
            _ => return Err("Unknown benchmark mode".into()),
        };
        let observation = fixture::observe(&run)?;
        if reference.is_some_and(|expected| expected[tick - 1] != observation) {
            return Err(format!("{mode} changed complete state at tick {tick}"));
        }
        if reference.is_none() {
            observations.push(observation);
        }
        ticks.push(json!({"tick":tick,"stage":stage(tick),"active_actors":if tick<34{count}else{count/2},"measurement":sample}));
    }
    let assertions = fixture::validate(&run, count)?;
    let final_hash = canonical_hash(&fixture::observe(&run)?)?;
    let started = Instant::now();
    let checkpoint = run.checkpoint()?;
    let checkpoint_ms = started.elapsed().as_secs_f64() * 1000.;
    let checkpoint_bytes = serde_json::to_vec(&checkpoint)
        .map_err(|e| e.to_string())?
        .len();
    let restore_builder = fixture::builder(count)?;
    let started = Instant::now();
    let restored = restore_builder.restore_checkpoint(fixture::scene(), checkpoint)?;
    let restore_ms = started.elapsed().as_secs_f64() * 1000.;
    if fixture::observe(&restored)? != fixture::observe(&run)? {
        return Err("Benchmark final restore changed complete state".into());
    }
    Ok((
        json!({"mode":mode,"startup_ms":startup_ms,"checkpoint_ms":checkpoint_ms,"checkpoint_bytes":checkpoint_bytes,"restore_ms":restore_ms,"assertions":assertions,"final_hash":final_hash,"ticks":ticks,"series_ms":series}),
        observations,
    ))
}
fn option(name: &str, default: usize) -> Result<usize, String> {
    let args: Vec<_> = std::env::args().collect();
    args.iter()
        .position(|arg| arg == name)
        .map(|i| {
            args.get(i + 1)
                .ok_or_else(|| format!("Missing {name}"))?
                .parse()
                .map_err(|_| format!("Invalid {name}"))
        })
        .unwrap_or(Ok(default))
}
fn run() -> Result<Value, String> {
    let rounds = option("--runs", 3)?;
    let selected = option("--actors", 0)?;
    if !(1..=10).contains(&rounds) || (selected != 0 && !fixture::COUNTS.contains(&selected)) {
        return Err("Require --runs1..10 and --actors8|32|64".into());
    }
    let counts: Vec<_> = fixture::COUNTS
        .into_iter()
        .filter(|&count| selected == 0 || count == selected)
        .collect();
    let mut trials = Vec::new();
    for count in counts {
        // One uninstrumented warmup per actor count, outside all retained timing.
        let (_, reference) = execute(count, "elapsed", None)?;
        let mut runs = Vec::new();
        for round in 0..rounds {
            let modes = ["elapsed", "allocation", "profile"];
            let mut results = Vec::new();
            for offset in 0..3 {
                results.push(execute(count, modes[(round + offset) % 3], Some(&reference))?.0);
            }
            runs.push(json!({"round":round,"measurements":results}));
        }
        let oracle_hashes: Vec<_> = reference
            .iter()
            .map(canonical_hash)
            .collect::<Result<_, _>>()?;
        trials.push(json!({"actors":count,"runs":runs,"oracle":reference.last(),"oracle_hashes":oracle_hashes}));
    }
    Ok(
        json!({"passed":true,"profile":if cfg!(debug_assertions){"debug"}else{"release"},"ticks":fixture::TICKS,"trials":trials,
        "scope":"Single-thread native complete Engine::step CPU elapsed time, allocation requests, and existing profiler attribution in separate executions. One uninstrumented warmup per count; rotated mode order. Every measured tick compares complete authoritative snapshot and checkpoint to the warmup. Observation, comparison and serialization are outside tick measurement. Allocation bytes are requested allocation/reallocation bytes, not live heap or RSS. Profile parent/child series overlap and must not be added. First tick includes one batched runtime spawn; tick33 queues half for destruction; tick34 flushes destruction; surviving actors continue timers, navigation and animation through tick72. No rendering/device claim; placeholder sprite texture is not admitted to GPU."}),
    )
}
fn main() {
    match run() {
        Ok(report) => println!("{}", report),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
