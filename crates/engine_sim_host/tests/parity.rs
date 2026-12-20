//! The hosted Wasm module must be the same simulation as the natively linked one.
//!
//! These tests need the module built from `engine_sim_module`; run them with
//! `scripts/check-sim-module.sh`, which builds it and passes `--ignored`. They are
//! ignored otherwise so a plain workspace test never reports parity it did not run.
use engine_core::InputState;
use engine_runtime::Simulation;
use engine_sim_host::{HostError, HostLimits, WasmSimulation};
use std::path::{Path, PathBuf};

const NEEDS_MODULE: &str = "needs the Wasm module: run scripts/check-sim-module.sh";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn module_bytes() -> Vec<u8> {
    let path = std::env::var_os("KILN_SIM_MODULE").map_or_else(
        || workspace().join("target/wasm32-unknown-unknown/wasm-release/engine_sim_module.wasm"),
        PathBuf::from,
    );
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{NEEDS_MODULE} (or set KILN_SIM_MODULE); {}: {error}",
            path.display()
        )
    })
}

fn scene(name: &str) -> String {
    std::fs::read_to_string(workspace().join("examples").join(name)).unwrap()
}

/// A fixed, varied input script built only from actions the scene registers, so
/// both sides receive byte-identical logical input.
fn script(reference: &Simulation, ticks: u64) -> Vec<InputState> {
    let candidates = ["move_x", "move_z", "dash", "jump", "fire"];
    let known: Vec<&str> = candidates
        .into_iter()
        .filter(|name| reference.engine().world().has_action(name))
        .collect();
    (0..ticks)
        .map(|tick| {
            let mut input = InputState::default();
            for (index, name) in known.iter().enumerate() {
                let phase = (tick / (7 + 3 * index as u64)) % 4;
                let value = match (*name, phase) {
                    ("dash" | "jump" | "fire", 1) => 1.0,
                    ("dash" | "jump" | "fire", _) => 0.0,
                    (_, 0) => 1.0,
                    (_, 1) => 0.0,
                    (_, 2) => -1.0,
                    _ => 0.5,
                };
                if value != 0.0 {
                    input.actions.insert((*name).to_owned(), value);
                }
            }
            input
        })
        .collect()
}

/// Steps both simulations through `inputs`, comparing the canonical state hash
/// after every tick. Returns the final hash.
fn run_in_lockstep(
    native: &mut Simulation,
    hosted: &mut WasmSimulation,
    inputs: &[InputState],
    label: &str,
) -> String {
    for input in inputs {
        native.engine_mut().step(input.clone()).unwrap();
        hosted.step(input).unwrap();
        let expected = native.engine().state_hash().unwrap();
        let actual = hosted.state_hash().unwrap();
        assert_eq!(
            actual,
            expected,
            "{label}: state diverged at tick {}",
            native.engine().tick()
        );
    }
    assert_eq!(hosted.tick().unwrap(), Some(native.engine().tick()));
    native.engine().state_hash().unwrap()
}

/// Runs in every workspace test: the two crates must agree on the boundary version
/// without either depending on the other in production.
#[test]
fn host_and_module_declare_the_same_boundary_version() {
    assert_eq!(engine_sim_host::ABI_VERSION, engine_sim_module::ABI_VERSION);
}

#[test]
#[ignore = "needs the Wasm module: run scripts/check-sim-module.sh"]
fn hosted_module_matches_native_state_hash_every_tick() {
    let wasm = module_bytes();
    for (name, seed, ticks) in [
        ("arena.scene.json", 7, 240),
        ("physics.scene.json", 1, 240),
        ("physics-joints.scene.json", 3, 240),
        ("physics-coins.scene.json", 11, 180),
        ("particles2d.scene.json", 5, 120),
    ] {
        let text = scene(name);
        let mut native = Simulation::from_json(&text, seed, false).unwrap();
        let mut hosted = WasmSimulation::load(&wasm).unwrap();
        assert_eq!(hosted.tick().unwrap(), None);
        hosted.create(&text, seed).unwrap();
        assert_eq!(
            hosted.state_hash().unwrap(),
            native.engine().state_hash().unwrap(),
            "{name}: startup state differs"
        );
        let startup = native.engine().state_hash().unwrap();
        let inputs = script(&native, ticks);
        let finished = run_in_lockstep(&mut native, &mut hosted, &inputs, name);
        // Guard the comparison itself: the run must actually have changed state.
        assert_ne!(finished, startup, "{name}: simulation never advanced");
        // Presentation samples the same state: the snapshots are equal as values.
        assert_eq!(
            hosted.snapshot().unwrap(),
            native.engine().snapshot().unwrap(),
            "{name}: snapshot differs"
        );
    }
}

#[test]
#[ignore = "needs the Wasm module: run scripts/check-sim-module.sh"]
fn checkpoints_cross_the_boundary_in_both_directions() {
    let wasm = module_bytes();
    let text = scene("physics.scene.json");
    let mut native = Simulation::from_json(&text, 9, false).unwrap();
    let mut hosted = WasmSimulation::load(&wasm).unwrap();
    hosted.create(&text, 9).unwrap();
    let inputs = script(&native, 180);
    run_in_lockstep(&mut native, &mut hosted, &inputs[..90], "before checkpoint");

    // Wasm -> native: a fresh native simulation continues the module's checkpoint.
    let from_module = hosted.checkpoint().unwrap();
    assert_eq!(from_module, native.try_checkpoint().unwrap());
    let mut native_resumed = Simulation::from_json(&text, 9, false).unwrap();
    native_resumed.restore(from_module).unwrap();

    // Native -> Wasm: a replacement module instance continues the native checkpoint.
    // This is the hot-reload path: new instance, same authoritative state.
    let mut replacement = WasmSimulation::load(&wasm).unwrap();
    replacement.create(&text, 9).unwrap();
    replacement
        .restore(&native.try_checkpoint().unwrap())
        .unwrap();

    let expected = run_in_lockstep(&mut native, &mut hosted, &inputs[90..], "original pair");
    let resumed = run_in_lockstep(
        &mut native_resumed,
        &mut replacement,
        &inputs[90..],
        "resumed pair",
    );
    assert_eq!(resumed, expected);
}

#[test]
#[ignore = "needs the Wasm module: run scripts/check-sim-module.sh"]
fn the_real_module_reports_engine_refusals_and_honours_fuel() {
    let wasm = module_bytes();
    let mut hosted = WasmSimulation::load(&wasm).unwrap();
    // Calls before creation and malformed scenes are refusals, not traps.
    assert!(matches!(
        hosted.state_hash(),
        Err(HostError::Refused { status: 3, .. })
    ));
    assert!(matches!(
        hosted.create("{\"not\":\"a scene\"}", 1),
        Err(HostError::Refused { status: 2, .. })
    ));
    hosted.create(&scene("physics.scene.json"), 1).unwrap();
    hosted.step(&InputState::default()).unwrap();

    // A budget far below one tick stops the module deterministically.
    let limits = HostLimits {
        fuel_per_call: Some(1_000),
    };
    let mut starved = WasmSimulation::load_with_limits(&wasm, limits).unwrap();
    assert!(matches!(
        starved.create(&scene("physics.scene.json"), 1),
        Err(HostError::Trap(_))
    ));
}
