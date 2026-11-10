//! Input tapes and the headless scenario of the device lab (SPK-3; spikes.md sections 3.4 and 3.5).
//!
//! Host-testable like `lab_core`: `native/mobile/lab.rs` and `lab_profile.rs` hold the device glue.
//!
//! * `InputTape` is `engine.input-tape@1`: tick-indexed `engine_core::InputState` frames, neutral
//!   input between frames, an optional `loop_ticks` repeat. The phone feeds `input_at` through the
//!   ordinary input lane in place of sampled touches; `expand` gives the dense per-tick form
//!   `engine profile` takes as scenario `actions`.
//! * `HeadlessScenario` is `engine.headless-scenario@1`. `execute` is the phone-side
//!   `engine profile`: one unprofiled reference run, uninstrumented warm-ups, then measured runs,
//!   each on a fresh simulation, summarized with `engine_runtime::profile_stats`, the code
//!   `engine profile` itself uses. It opens no device and reads no state a tick could see.
use crate::{
    Result,
    lab_core::{MAX_INPUT_FILE_BYTES, check_relative, check_sha256},
};
use engine_core::{InputState, TickProfile, ValidationPolicy, ValidationReceipt};
use engine_runtime::{
    Simulation,
    profile_stats::{Statistics, statistics},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

pub const TAPE_FORMAT: &str = "engine.input-tape@1";
pub const SCENARIO_FORMAT: &str = "engine.headless-scenario@1";
pub const MAX_TAPE_FRAMES: usize = 4_096;
/// The longest lab run (7,200 s) at the tick rate: no tape frame or loop is longer.
pub const MAX_TAPE_TICKS: u32 = 7_200 * engine_core::TICK_HZ;

// The limits `engine profile` applies to its request (`engine_cli::profile`).
pub const MAX_TICKS: u32 = 10_000;
pub const MAX_TOTAL_TICKS: u32 = 30_000;
pub const MAX_SAMPLES: usize = 128;
const MAX_SERIES: usize = 256;
const MAX_TIMING_VALUES: usize = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TapeFile {
    format: String,
    tick_hz: u32,
    #[serde(default)]
    loop_ticks: Option<u32>,
    frames: Vec<TapeFrame>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TapeFrame {
    tick: u32,
    input: InputState,
}

/// A parsed, validated `engine.input-tape@1`.
#[derive(Clone, Debug, PartialEq)]
pub struct InputTape {
    loop_ticks: Option<u32>,
    /// Ascending, unique ticks.
    frames: Vec<(u32, InputState)>,
}

impl InputTape {
    /// At most `MAX_INPUT_FILE_BYTES` and `MAX_TAPE_FRAMES`; `format`, `tick_hz` 60, ascending unique
    /// frame ticks, each below `loop_ticks` when there is one; unknown fields are rejected.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > MAX_INPUT_FILE_BYTES {
            return Err("Input tape exceeds 2 MiB".into());
        }
        let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
        let value = engine_model::parse_unique_json(text, MAX_INPUT_FILE_BYTES as usize)?;
        let file: TapeFile = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if file.format != TAPE_FORMAT {
            return Err(format!("Input tape format must be {TAPE_FORMAT}"));
        }
        if file.tick_hz != engine_core::TICK_HZ {
            return Err(format!(
                "Input tape tick_hz must be {}",
                engine_core::TICK_HZ
            ));
        }
        if file.frames.len() > MAX_TAPE_FRAMES {
            return Err(format!("Input tape holds at most {MAX_TAPE_FRAMES} frames"));
        }
        let limit = file.loop_ticks.unwrap_or(MAX_TAPE_TICKS);
        if !(1..=MAX_TAPE_TICKS).contains(&limit) {
            return Err(format!("loop_ticks must be 1 to {MAX_TAPE_TICKS}"));
        }
        let mut previous = None;
        for frame in &file.frames {
            if frame.tick >= limit || previous.is_some_and(|last| frame.tick <= last) {
                return Err(format!(
                    "Input tape frames must have ascending unique ticks below {limit}; saw {}",
                    frame.tick
                ));
            }
            previous = Some(frame.tick);
            frame.input.validate()?;
        }
        Ok(Self {
            loop_ticks: file.loop_ticks,
            frames: file
                .frames
                .into_iter()
                .map(|frame| (frame.tick, frame.input))
                .collect(),
        })
    }

    /// The input stepped at run tick `tick` (0 is the first tick after the lab run starts): the
    /// frame for it (after the `loop_ticks` wrap), else neutral input.
    pub fn input_at(&self, tick: u64) -> InputState {
        let tick = match self.loop_ticks {
            Some(length) => tick % u64::from(length),
            None => tick,
        };
        self.frames
            .binary_search_by_key(&tick, |(at, _)| u64::from(*at))
            .map(|index| self.frames[index].1.clone())
            .unwrap_or_default()
    }

    /// The first `ticks` inputs as the dense list `engine profile` takes as scenario `actions`.
    pub fn expand(&self, ticks: u32) -> Vec<InputState> {
        (0..u64::from(ticks))
            .map(|tick| self.input_at(tick))
            .collect()
    }
}

/// `{path, sha256}` of a tape the scenario names, as the request names a tape.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TapeRef {
    pub path: String,
    pub sha256: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    pub tick: u64,
    pub state_hash: String,
}

/// `engine.headless-scenario@1`. `runs`, `warmup_runs` and `max_samples` default as
/// `engine profile`'s do. `seed` (default 1, the seed a play session uses) is the scenario seed of
/// the desktop reference run: the simulation seed is part of `state_hash`. `max_samples` is accepted
/// for parity with the profile request; the phone report has no slow-tick list.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct HeadlessScenario {
    pub format: String,
    pub ticks: u32,
    #[serde(default = "default_runs")]
    pub runs: u32,
    #[serde(default = "default_warmup")]
    pub warmup_runs: u32,
    #[serde(default = "default_samples")]
    pub max_samples: usize,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default)]
    pub tape: Option<TapeRef>,
    pub expected: Expected,
}
fn default_runs() -> u32 {
    3
}
fn default_warmup() -> u32 {
    1
}
fn default_samples() -> usize {
    16
}
fn default_seed() -> u64 {
    1
}

impl HeadlessScenario {
    /// Parse and bound-check: the `engine profile` limits (1 to 10,000 ticks, 1 to 10 runs, at most
    /// 3 warm-ups, 30,000 ticks over the reference, warm-ups and runs), `expected.tick` equal to
    /// `ticks`, a lowercase 64-digit `expected.state_hash`, and `tapes/<name>.json` for the tape.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > MAX_INPUT_FILE_BYTES {
            return Err("Headless scenario exceeds 2 MiB".into());
        }
        let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
        let value = engine_model::parse_unique_json(text, MAX_INPUT_FILE_BYTES as usize)?;
        let scenario: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if scenario.format != SCENARIO_FORMAT {
            return Err(format!(
                "Headless scenario format must be {SCENARIO_FORMAT}"
            ));
        }
        let executions = scenario
            .runs
            .checked_add(scenario.warmup_runs)
            .and_then(|n| n.checked_add(1));
        let total = executions.and_then(|n| n.checked_mul(scenario.ticks));
        if !(1..=10).contains(&scenario.runs)
            || scenario.warmup_runs > 3
            || !(1..=MAX_TICKS).contains(&scenario.ticks)
            || scenario.max_samples > MAX_SAMPLES
            || total.is_none_or(|ticks| ticks > MAX_TOTAL_TICKS)
        {
            return Err("Headless scenario exceeds the engine profile execution limits".into());
        }
        if scenario.expected.tick != u64::from(scenario.ticks) {
            return Err("expected.tick must equal ticks".into());
        }
        check_sha256(&scenario.expected.state_hash, "expected.state_hash")?;
        if let Some(tape) = &scenario.tape {
            check_relative(&tape.path, "tapes", "tape.path")?;
            check_sha256(&tape.sha256, "tape.sha256")?;
        }
        Ok(scenario)
    }

    /// Run the scenario as `engine profile` does. `new_simulation` builds a fresh simulation (the
    /// scenario's seed, no devices); `on_tick` sees every measured tick's profile. `tape` is
    /// `None` for neutral input. The reference and the warm-ups always run `Full`, so the phone's
    /// reference hash is a Full hash; only the measured runs take `validation`.
    pub fn execute(
        &self,
        tape: Option<&InputTape>,
        validation: ValidationPolicy,
        mut new_simulation: impl FnMut() -> Result<Simulation>,
        mut on_tick: impl FnMut(&TickProfile),
    ) -> Result<HeadlessOutcome> {
        let inputs = match tape {
            Some(tape) => tape.expand(self.ticks),
            None => vec![InputState::default(); self.ticks as usize],
        };
        let mut hash_of =
            |profiled: bool, series: &mut Series| -> Result<(String, ValidationReceipt)> {
                let mut simulation = new_simulation()?;
                let policy = if profiled {
                    validation
                } else {
                    ValidationPolicy::Full
                };
                simulation.engine_mut().set_validation_policy(policy)?;
                let start = Instant::now();
                let mut clock = || start.elapsed().as_secs_f64() * 1000.;
                for input in &inputs {
                    if engine_features::needs_chunk_pages(simulation.engine().world())? {
                        return Err(
                            "headless_profile does not support streamed terrain/tile pages".into(),
                        );
                    }
                    if profiled {
                        let (result, profile) = simulation
                            .engine_mut()
                            .step_profiled(input.clone(), &mut clock);
                        series.add_tick(&profile)?;
                        on_tick(&profile);
                        result.map_err(|e| format!("headless step failed: {e}"))?;
                    } else {
                        simulation
                            .engine_mut()
                            .step(input.clone())
                            .map_err(|e| format!("headless step failed: {e}"))?;
                    }
                }
                let snapshot = simulation.engine().snapshot()?;
                match snapshot.fault {
                    Some(fault) => Err(format!("headless run faulted: {fault}")),
                    None => Ok((
                        snapshot.state_hash,
                        simulation.engine().validation_receipt(),
                    )),
                }
            };
        let mut series = Series::default();
        let reference = hash_of(false, &mut series)?.0;
        let mut matches = reference == self.expected.state_hash;
        for _ in 0..self.warmup_runs {
            matches &= hash_of(false, &mut series)?.0 == self.expected.state_hash;
        }
        let mut state_hashes = Vec::new();
        let mut receipt = None;
        for _ in 0..self.runs {
            let (hash, run_receipt) = hash_of(true, &mut series)?;
            matches &= hash == self.expected.state_hash;
            state_hashes.push(hash);
            receipt = Some(run_receipt);
        }
        let clock_valid = !series.clock_invalid;
        Ok(HeadlessOutcome {
            ticks: self.ticks,
            runs: self.runs,
            statistics: series.statistics(),
            state_hashes,
            validation: receipt.ok_or("headless scenario has no measured run")?,
            passed: matches && clock_valid,
        })
    }
}

/// Timing series by name (`tick.total`, `phase.<name>`, `system.<name>`), with `engine profile`'s
/// admission rules: a negative or non-finite duration invalidates the clock and is not recorded,
/// and the series and value counts are bounded.
#[derive(Default)]
struct Series {
    values: BTreeMap<String, Vec<f64>>,
    count: usize,
    clock_invalid: bool,
}
impl Series {
    fn add(&mut self, name: String, duration: f64) -> Result<()> {
        if !duration.is_finite() || duration < 0. {
            self.clock_invalid = true;
            return Ok(());
        }
        if self.count >= MAX_TIMING_VALUES
            || (!self.values.contains_key(&name) && self.values.len() >= MAX_SERIES)
        {
            return Err("Measured timing data exceeds the bounded report workspace".into());
        }
        self.count += 1;
        self.values.entry(name).or_default().push(duration);
        Ok(())
    }
    fn add_tick(&mut self, tick: &TickProfile) -> Result<()> {
        self.clock_invalid |= !tick.clock_valid;
        self.add("tick.total".into(), tick.total_ms)?;
        for phase in &tick.phases {
            self.add(format!("phase.{}", phase.name), phase.duration_ms)?;
        }
        for system in &tick.systems {
            self.add(format!("system.{}", system.name), system.duration_ms)?;
        }
        Ok(())
    }
    fn statistics(self) -> BTreeMap<String, Statistics> {
        self.values
            .into_iter()
            .filter_map(|(name, mut values)| Some((name, statistics(&mut values)?)))
            .collect()
    }
}

/// What a headless run measured; `to_json` is the report's `headless` object.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadlessOutcome {
    pub ticks: u32,
    pub runs: u32,
    pub statistics: BTreeMap<String, Statistics>,
    /// The final `state_hash` of each measured run.
    pub state_hashes: Vec<String>,
    /// The schedule receipt of the last measured run.
    pub validation: ValidationReceipt,
    /// The reference run, the warm-ups and every measured run reached `expected.state_hash` on a
    /// valid clock.
    pub passed: bool,
}
impl HeadlessOutcome {
    pub fn to_json(&self) -> Value {
        json!({
            "ticks": self.ticks, "runs": self.runs, "statistics": self.statistics,
            "state_hashes": self.state_hashes, "passed": self.passed,
            "validation_policy": {
                "policy": self.validation.policy,
                "full_steps": self.validation.full_steps,
                "partial_steps": self.validation.partial_steps,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ARENA: &str = include_str!("../../../examples/arena.scene.json");
    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn tape(value: Value) -> Result<InputTape> {
        InputTape::parse(&serde_json::to_vec(&value).unwrap())
    }
    fn frame(tick: u32, action: &str, value: f32) -> Value {
        json!({"tick": tick, "input": {"actions": {action: value}, "messages": []}})
    }
    fn tap_tape() -> InputTape {
        tape(json!({
            "format": TAPE_FORMAT, "tick_hz": 60, "loop_ticks": 10,
            "frames": [frame(2, "tap", 1.), frame(3, "tap", 1.), frame(7, "dash", 1.)],
        }))
        .unwrap()
    }

    #[test]
    fn input_at_is_neutral_between_frames_and_wraps_at_loop_ticks() {
        let tape = tap_tape();
        let tap = tape.input_at(2);
        assert_eq!(tap.action("tap"), 1.);
        assert_eq!(tape.input_at(3), tap);
        for neutral in [0, 1, 4, 5, 6, 8, 9] {
            assert_eq!(
                tape.input_at(neutral),
                InputState::default(),
                "tick {neutral}"
            );
        }
        // Wraps: tick 12 is frame 2 of the second pass, tick 10_007 the dash of the 1,001st.
        assert_eq!(tape.input_at(12), tap);
        assert_eq!(tape.input_at(10_007).action("dash"), 1.);
        assert_eq!(tape.input_at(10_008), InputState::default());
    }

    #[test]
    fn a_tape_without_loop_ticks_plays_once() {
        let once = tape(json!({
            "format": TAPE_FORMAT, "tick_hz": 60, "frames": [frame(1, "tap", 1.)],
        }))
        .unwrap();
        assert_eq!(once.input_at(1).action("tap"), 1.);
        assert_eq!(once.input_at(61), InputState::default());
        assert_eq!(once.input_at(u64::MAX), InputState::default());
    }

    #[test]
    fn expand_is_the_dense_form_engine_profile_takes() {
        let tape = tap_tape();
        let dense = tape.expand(25);
        assert_eq!(dense.len(), 25);
        for (tick, input) in dense.iter().enumerate() {
            assert_eq!(*input, tape.input_at(tick as u64));
        }
        // The same JSON as scenario `actions` (omitted actions are the default input).
        assert_eq!(dense[2].actions.len(), 1);
        assert!(dense[0].actions.is_empty());
        assert!(tape.expand(0).is_empty());
    }

    #[test]
    fn parse_enforces_the_format_and_bounds() {
        let frames = || json!([frame(0, "tap", 1.)]);
        let base = |extra: Value| {
            let mut value = json!({"format": TAPE_FORMAT, "tick_hz": 60, "frames": frames()});
            for (key, field) in extra.as_object().unwrap() {
                value[key] = field.clone();
            }
            value
        };
        assert!(tape(base(json!({}))).is_ok());
        for (name, bad) in [
            ("format", base(json!({"format": "engine.input-tape@2"}))),
            ("tick_hz", base(json!({"tick_hz": 30}))),
            ("unknown field", base(json!({"extra": 1}))),
            ("zero loop", base(json!({"loop_ticks": 0}))),
            ("huge loop", base(json!({"loop_ticks": MAX_TAPE_TICKS + 1}))),
            (
                "frame past the loop",
                base(json!({"loop_ticks": 5, "frames": [frame(5, "tap", 1.)]})),
            ),
            (
                "unsorted",
                base(json!({"frames": [frame(4, "tap", 1.), frame(3, "tap", 1.)]})),
            ),
            (
                "duplicate",
                base(json!({"frames": [frame(4, "tap", 1.), frame(4, "tap", 1.)]})),
            ),
            (
                "frame past the longest run",
                base(json!({"frames": [frame(MAX_TAPE_TICKS, "tap", 1.)]})),
            ),
            (
                "input without actions",
                base(json!({"frames": [{"tick": 0, "input": {}}]})),
            ),
            (
                "unknown input field",
                base(json!({"frames": [{"tick": 0, "input": {"actions": {}, "x": 1}}]})),
            ),
        ] {
            assert!(tape(bad).is_err(), "{name} must be rejected");
        }
        let many: Vec<Value> = (0..=MAX_TAPE_FRAMES as u32)
            .map(|t| frame(t, "tap", 1.))
            .collect();
        assert!(tape(base(json!({"frames": many}))).is_err(), "4,097 frames");
        let at_limit: Vec<Value> = (0..MAX_TAPE_FRAMES as u32)
            .map(|t| frame(t, "tap", 1.))
            .collect();
        assert!(
            tape(base(json!({"frames": at_limit}))).is_ok(),
            "4,096 frames"
        );
        assert!(
            InputTape::parse(
                br#"{"format":"engine.input-tape@1","tick_hz":60,"frames":[],"frames":[]}"#
            )
            .is_err(),
            "duplicate keys"
        );
        assert!(InputTape::parse(&vec![b' '; MAX_INPUT_FILE_BYTES as usize + 1]).is_err());
    }

    fn scenario(extra: Value) -> Vec<u8> {
        let mut value = json!({
            "format": SCENARIO_FORMAT, "ticks": 3600, "runs": 3, "warmup_runs": 1, "max_samples": 16,
            "tape": {"path": "tapes/w64-soak.json", "sha256": HASH},
            "expected": {"tick": 3600, "state_hash": HASH},
        });
        for (key, field) in extra.as_object().unwrap() {
            if field.is_null() {
                value.as_object_mut().unwrap().remove(key);
            } else {
                value[key] = field.clone();
            }
        }
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn scenario_parse_reads_the_spec_example_and_applies_profile_defaults() {
        let parsed = HeadlessScenario::parse(&scenario(json!({}))).unwrap();
        assert_eq!(
            (parsed.ticks, parsed.runs, parsed.warmup_runs),
            (3600, 3, 1)
        );
        assert_eq!((parsed.max_samples, parsed.seed), (16, 1));
        assert_eq!(parsed.tape.unwrap().path, "tapes/w64-soak.json");
        let minimal = HeadlessScenario::parse(&scenario(
            json!({"runs": null, "warmup_runs": null, "max_samples": null, "tape": null, "seed": 17}),
        ))
        .unwrap();
        assert_eq!(
            (minimal.runs, minimal.warmup_runs, minimal.max_samples),
            (3, 1, 16)
        );
        assert_eq!((minimal.seed, minimal.tape), (17, None));
    }

    #[test]
    fn scenario_parse_enforces_the_profile_limits() {
        for (name, extra) in [
            ("format", json!({"format": "engine.headless-scenario@2"})),
            ("unknown field", json!({"extras": 1})),
            (
                "zero ticks",
                json!({"ticks": 0, "expected": {"tick": 0, "state_hash": HASH}}),
            ),
            (
                "too many ticks",
                json!({"ticks": 10_001, "expected": {"tick": 10_001, "state_hash": HASH}, "runs": 1, "warmup_runs": 0}),
            ),
            ("zero runs", json!({"runs": 0})),
            (
                "eleven runs",
                json!({"runs": 11, "ticks": 100, "expected": {"tick": 100, "state_hash": HASH}}),
            ),
            ("four warm-ups", json!({"warmup_runs": 4})),
            (
                "too many total ticks",
                json!({"ticks": 6001, "expected": {"tick": 6001, "state_hash": HASH}}),
            ),
            ("samples", json!({"max_samples": 129})),
            (
                "expected tick",
                json!({"expected": {"tick": 3599, "state_hash": HASH}}),
            ),
            (
                "hash",
                json!({"expected": {"tick": 3600, "state_hash": "ABC"}}),
            ),
            (
                "tape path",
                json!({"tape": {"path": "../tapes/x.json", "sha256": HASH}}),
            ),
            (
                "tape sha256",
                json!({"tape": {"path": "tapes/x.json", "sha256": "x"}}),
            ),
            ("no expectation", json!({"expected": null})),
        ] {
            assert!(
                HeadlessScenario::parse(&scenario(extra)).is_err(),
                "{name} must be rejected"
            );
        }
    }

    fn arena(seed: u64) -> impl FnMut() -> Result<Simulation> {
        move || Simulation::from_json(ARENA, seed, false)
    }
    fn arena_tape() -> InputTape {
        tape(json!({
            "format": TAPE_FORMAT, "tick_hz": 60, "loop_ticks": 40,
            "frames": [frame(1, "move_x", 1.), frame(2, "move_x", 1.), frame(10, "dash", 1.),
                       frame(20, "move_z", -1.), frame(21, "move_z", -1.)],
        }))
        .unwrap()
    }
    /// The direct computation: step a fresh simulation with the dense inputs.
    fn reference_hash(tape: &InputTape, ticks: u32, seed: u64) -> String {
        let mut simulation = arena(seed)().unwrap();
        for input in tape.expand(ticks) {
            simulation.engine_mut().step(input).unwrap();
        }
        simulation.engine().snapshot().unwrap().state_hash
    }
    fn arena_scenario(ticks: u32, seed: u64, hash: &str) -> HeadlessScenario {
        HeadlessScenario::parse(&scenario(json!({
            "ticks": ticks, "runs": 2, "warmup_runs": 1, "seed": seed, "tape": null,
            "expected": {"tick": ticks, "state_hash": hash},
        })))
        .unwrap()
    }

    #[test]
    fn execute_reaches_the_direct_state_hash_and_reports_exact_statistics() {
        let tape = arena_tape();
        let hash = reference_hash(&tape, 90, 3);
        let neutral = reference_hash(
            &InputTape::parse(br#"{"format":"engine.input-tape@1","tick_hz":60,"frames":[]}"#)
                .unwrap(),
            90,
            3,
        );
        assert_ne!(
            hash, neutral,
            "the tape must change the simulation for this test to mean anything"
        );
        let mut profiles = Vec::new();
        let outcome = arena_scenario(90, 3, &hash)
            .execute(Some(&tape), ValidationPolicy::Full, arena(3), |profile| {
                profiles.push(profile.clone())
            })
            .unwrap();
        assert!(outcome.passed);
        assert_eq!(outcome.state_hashes, [hash.clone(), hash]);
        assert_eq!(
            profiles.len(),
            2 * 90,
            "every measured tick, none of the reference or warm-up"
        );
        let total = &outcome.statistics["tick.total"];
        assert_eq!(total.count, 180);
        // The shared statistics code over the same samples.
        let mut samples: Vec<f64> = profiles.iter().map(|p| p.total_ms).collect();
        assert_eq!(*total, statistics(&mut samples).unwrap());
        assert!(
            outcome
                .statistics
                .keys()
                .any(|name| name.starts_with("phase."))
        );
        assert!(outcome.statistics["phase.world_validation"].count == 180);
        let json = outcome.to_json();
        assert_eq!(json["ticks"], 90);
        assert_eq!(json["runs"], 2);
        assert_eq!(json["passed"], true);
        assert_eq!(json["statistics"]["tick.total"]["count"], 180);
        assert!(json["statistics"]["tick.total"]["p95_ms"].is_f64());
    }

    #[test]
    fn execute_fails_a_mismatched_hash_and_a_different_seed() {
        let tape = arena_tape();
        let wrong = arena_scenario(60, 3, HASH)
            .execute(Some(&tape), ValidationPolicy::Full, arena(3), |_| {})
            .unwrap();
        assert!(!wrong.passed);
        assert_eq!(wrong.state_hashes.len(), 2);
        // The seed is part of the state hash: a seed-1 simulation does not reach seed 3's hash.
        let hash = reference_hash(&tape, 60, 3);
        assert_ne!(hash, reference_hash(&tape, 60, 1));
        let other = arena_scenario(60, 3, &hash)
            .execute(Some(&tape), ValidationPolicy::Full, arena(1), |_| {})
            .unwrap();
        assert!(!other.passed);
    }

    #[test]
    fn measured_runs_take_the_policy() {
        let tape = arena_tape();
        let hash = reference_hash(&tape, 90, 3);
        let scenario = arena_scenario(90, 3, &hash);
        let full = scenario
            .execute(Some(&tape), ValidationPolicy::Full, arena(3), |_| {})
            .unwrap();
        assert_eq!(full.validation.partial_steps, 0);
        let mut policies = Vec::new();
        let periodic = scenario
            .execute(
                Some(&tape),
                ValidationPolicy::Periodic { every: 30 },
                arena(3),
                |profile| policies.push(profile.clone()),
            )
            .unwrap();
        assert!(
            periodic.passed,
            "the reference and warm-ups are Full hashes"
        );
        assert_eq!(periodic.state_hashes, full.state_hashes);
        assert_eq!(
            periodic.validation.policy,
            ValidationPolicy::Periodic { every: 30 }
        );
        assert!(periodic.validation.partial_steps > 0);
        assert_eq!(
            periodic.validation.full_steps + periodic.validation.partial_steps,
            90
        );
        let json = periodic.to_json();
        assert_eq!(json["validation_policy"]["policy"], json!({"periodic": 30}));
        assert_eq!(
            json["validation_policy"]["partial_steps"],
            periodic.validation.partial_steps
        );
        assert_eq!(full.to_json()["validation_policy"]["policy"], "full");
    }

    #[test]
    fn execute_without_a_tape_steps_neutral_input() {
        let neutral =
            InputTape::parse(br#"{"format":"engine.input-tape@1","tick_hz":60,"frames":[]}"#)
                .unwrap();
        let hash = reference_hash(&neutral, 30, 1);
        assert!(
            arena_scenario(30, 1, &hash)
                .execute(None, ValidationPolicy::Full, arena(1), |_| {})
                .unwrap()
                .passed
        );
    }
}
