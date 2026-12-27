//! Opt-in recording. Keep at most one tape per active worker and one shared
//! winner. Selection follows the same input-order tie breaks as telemetry, never
//! completion order. No second bot run is needed to reconstruct a decision.
use super::config::{ResolvedConfig, build_episode_simulation};
use super::runner::{EpisodeResult, bounded_fault};
use super::{BotPolicyKind, CliError, EpisodeOutcomeKind, PlaytestRequest, ReplaySelector};
use engine_core::{Engine, InputState};
use engine_model::Scene;
use engine_runtime::{ApplicationFactory, Simulation};
use serde_json::{Value, json};
use std::sync::Mutex;

const MAX_INPUT_BYTES: usize = 512 * 1024;

#[derive(Default)]
pub(super) struct Tape {
    frames: Vec<InputState>,
    hashes: Vec<String>,
    bytes: usize,
    failed_input: Option<InputState>,
    pub(super) fault_digest: Option<String>,
}

impl Tape {
    // The original run owns these observations. Generating them on the
    // verification run would hide a transient difference that later converges.
    pub fn observe(&mut self, engine: &Engine) -> Result<(), String> {
        self.hashes.push(engine.state_hash()?);
        Ok(())
    }

    pub fn push(&mut self, input: &InputState) -> Result<(), String> {
        self.bytes += engine_cli_core::json_byte_len(input).map_err(|e| e.message)? + 1;
        if self.bytes > MAX_INPUT_BYTES {
            return Err(
                "Recording exceeds 512 KiB of input. Shorten max_ticks or omit replay.".into(),
            );
        }
        self.frames.push(input.clone());
        Ok(())
    }

    pub fn failed_step(&mut self) {
        self.failed_input = self.frames.pop();
    }

    // Retry the attempted step only on a fresh instance. Never step a game
    // after a failed mutation or infer recurrence just from the same seed.
    fn reproduce_fault(&self, fresh: Result<Simulation, String>) -> Result<(), Value> {
        let mut sim = fresh
            .map_err(|error| json!({"kind":"startup","boundary":0,"error":bounded_fault(error)}))?;
        let engine = sim.engine_mut();
        for (boundary, expected) in self.hashes.iter().enumerate() {
            let actual = engine.state_hash().map_err(|error| {
                json!({"kind":"hash_error","boundary":boundary,"error":bounded_fault(error)})
            })?;
            if actual != *expected {
                return Err(json!({"kind":"state_hash","boundary":boundary,
                    "expected":expected,"actual":actual}));
            }
            if let Some(frame) = self.frames.get(boundary) {
                engine.step(frame.clone()).map_err(|error| {
                    json!({"kind":"early_fault","boundary":boundary,"error":bounded_fault(error)})
                })?;
            }
        }
        let boundary = self.frames.len();
        let attempt = match &self.failed_input {
            Some(input) => engine.step(input.clone()),
            None => engine.validate_full().map(|_| ()),
        };
        match attempt {
            Ok(()) => Err(json!({"kind":"missing_fault","boundary":boundary})),
            Err(error) => {
                let digest = engine_cli_core::digest(error.as_bytes());
                if self.fault_digest.as_ref() == Some(&digest) {
                    Ok(())
                } else {
                    Err(json!({"kind":"different_fault","boundary":boundary,
                        "error":bounded_fault(error),"error_digest":digest}))
                }
            }
        }
    }
}

struct Candidate {
    rank: f64,
    index: usize,
    seed: u64,
    outcome: EpisodeOutcomeKind,
    score: Option<f64>,
    fault: Option<String>,
    tape: Tape,
}

pub(super) struct Recorder {
    policy: BotPolicyKind,
    selector: ReplaySelector,
    selected: Mutex<Option<Candidate>>,
}

impl Recorder {
    pub fn new(request: &PlaytestRequest) -> Option<Self> {
        Some(Self {
            policy: request.replay_policy.unwrap_or(request.policy),
            selector: request.replay?,
            selected: Mutex::new(None),
        })
    }

    pub fn records(&self, policy: BotPolicyKind, index: usize) -> bool {
        self.policy == policy && (self.selector != ReplaySelector::First || index == 0)
    }

    pub fn consider(&self, index: usize, episode: &EpisodeResult, tape: Tape) {
        use EpisodeOutcomeKind::{Fault, Loss, Win};
        let rank = match self.selector {
            ReplaySelector::First => Some(0.0),
            ReplaySelector::FastestWin if episode.outcome == Win => Some(-f64::from(episode.ticks)),
            ReplaySelector::FastestDeath if episode.outcome == Loss => {
                Some(-f64::from(episode.ticks))
            }
            ReplaySelector::HighestScore => episode.final_score,
            ReplaySelector::LongestStall if episode.longest_stall_ticks > 0 => {
                Some(f64::from(episode.longest_stall_ticks))
            }
            ReplaySelector::FirstFault if episode.outcome == Fault => Some(0.0),
            _ => None,
        };
        let Some(rank) = rank else { return };
        let mut selected = self
            .selected
            .lock()
            .expect("playtest recording mutex poisoned");
        if selected
            .as_ref()
            .is_some_and(|best| best.rank > rank || (best.rank == rank && best.index <= index))
        {
            return;
        }
        *selected = Some(Candidate {
            rank,
            index,
            seed: episode.seed,
            outcome: episode.outcome,
            score: episode.final_score,
            fault: episode.fault.clone(),
            tape,
        });
    }

    pub fn finish(
        self,
        config: &ResolvedConfig,
        scene: &Scene,
        factory: Option<ApplicationFactory>,
    ) -> Result<Value, CliError> {
        let selected = self
            .selected
            .into_inner()
            .expect("playtest recording mutex poisoned");
        let Some(candidate) = selected else {
            return Err(CliError::new(
                "playtest_replay_unavailable",
                "No episode matched the replay selector. Choose another outlier or use first.",
                json!({"selector":self.selector, "policy":self.policy}),
            ));
        };
        let inputs = &candidate.tape.frames;
        let hashes = &candidate.tape.hashes;
        let final_hash = hashes.last();
        let mut result = json!({
            "policy":self.policy, "selector":self.selector, "episode_index":candidate.index,
            "seed":candidate.seed, "outcome":candidate.outcome, "score":candidate.score,
            "completed_inputs":inputs.len(), "input_digest":engine_cli_core::json_digest(inputs)?,
            "verified":false,
        });
        // A faulted engine may have partially mutated state. Never advertise it
        // as a passing regression or append the failed input to the valid prefix.
        if let Some(fault) = candidate.fault {
            let check = candidate.tape.reproduce_fault(build_episode_simulation(
                scene,
                candidate.seed,
                factory,
                config.disable_presentation,
            ));
            result["failure"] = json!({"boundary":inputs.len(), "error":fault,
                "error_digest":candidate.tape.fault_digest,
                "reproduced":check.is_ok(),"divergence":check.err(),
                "input":candidate.tape.failed_input,"last_completed_hash":final_hash});
            result["completed_actions"] = json!(inputs);
            result["completed_hashes"] = json!(hashes);
        } else {
            result["final_state_hash"] = json!(final_hash);
            result["scenario"] = json!({
                "path":config.scene_path, "seed":candidate.seed, "ticks":inputs.len(),
                "actions":inputs, "checkpoint_at": inputs.len()/2,
                "assertions":[{"op":"eq", "path":"/state_hash", "value":final_hash}],
                "playtest":{"hashes":hashes,"pauses":[]},
            });
        }
        Ok(result)
    }
}
