use super::*;
use engine_core::random::RandomStream;
use std::num::NonZeroU32;

fn engine(run: &mut ScenarioRun) -> &mut engine_core::Engine {
    let ScenarioRuntime::Scene(sim) = &mut run.runtime else {
        unreachable!()
    };
    sim.engine_mut()
}

fn check(
    run: &ScenarioRun,
    request: &ScenarioRequest,
    at: u32,
    leaf: bool,
    stats: &mut Stats,
) -> Result<Option<Failure>, CliError> {
    stats.states += 1;
    stats.deepest_boundary = stats.deepest_boundary.max(at);
    let sample = invariants::observe(&run.runtime, &request.invariants, at)?;
    stats.invariant_checks += sample.checks;
    if let Some(first) = sample.first {
        return Ok(Some(Failure::Invariant(first)));
    }
    if leaf {
        stats.completed_tapes += 1;
        let mut reader = invariants::Reader::new(&run.runtime);
        for (i, assertion) in request.assertions.iter().enumerate() {
            let result = reader.evaluate(assertion)?;
            if result["passed"] != true {
                return Ok(Some(Failure::Assertion(i, result)));
            }
        }
    }
    Ok(None)
}

/// Always start from the same scene/seed/checkpoint. Exact incoming hashes
/// are verified before reduction and rebuilt for the outgoing witness.
pub(super) fn trial(
    case: &PreparedScenario,
    tape: &Tape,
    limits: Limits,
    stats: &mut Stats,
) -> Result<Option<Witness>, CliError> {
    let mut run = case.start()?;
    let controls = PlaytestScenario {
        checkpoint: None,
        hashes: None,
        pauses: tape.pauses.clone(),
    };
    for i in 0..=tape.frames.len() {
        if stats.states == limits.max_states {
            stats.exhausted = Some("max_states");
            break;
        }
        if i > 0 {
            if stats.steps == limits.max_steps {
                stats.exhausted = Some("max_steps");
                break;
            }
            stats.steps += 1;
            if !run.step(tape.frames[i - 1].clone()) {
                return Ok(Some(Witness {
                    tape: tape.prefix(i),
                    failure: Failure::Fault(run.fault.unwrap()),
                }));
            }
        }
        controls.apply_boundary(engine(&mut run), i as u32)?;
        if let Some(failure) = check(&run, &case.request, i as u32, i == tape.frames.len(), stats)?
        {
            return Ok(Some(Witness {
                tape: tape.prefix(i),
                failure,
            }));
        }
    }
    Ok(None)
}

fn generated(choices: &[InputState], path: &[u8]) -> Tape {
    Tape {
        frames: path.iter().map(|i| choices[*i as usize].clone()).collect(),
        pauses: vec![],
    }
}

/// Keep only choice indices and content hashes in the frontier. Replay one
/// prefix per parent, use a single typed rollback snapshot for its children,
/// and check the parent digest on every reconstruction. Do not collapse depth.
fn breadth_first(
    case: &PreparedScenario,
    choices: &[InputState],
    limits: Limits,
    stats: &mut Stats,
) -> Result<Option<Witness>, CliError> {
    let depth = case.request.ticks as usize;
    let mut run = case.start()?;
    if let Some(failure) = check(&run, &case.request, 0, depth == 0, stats)? {
        return Ok(Some(Witness {
            tape: generated(choices, &[]),
            failure,
        }));
    }
    if depth == 0 {
        return Ok(None);
    }
    let hash = run.runtime.state_hash().map_err(crate::runtime_error)?;
    let mut visited = BTreeSet::from([(0usize, hash.clone())]);
    let mut queue = VecDeque::from([(Vec::<u8>::new(), hash)]);
    let initial = engine(&mut run)
        .fast_snapshot()
        .map_err(crate::runtime_error)?;
    while let Some((path, parent_hash)) = queue.pop_front() {
        if !path.is_empty() {
            engine(&mut run)
                .fast_restore(&initial)
                .map_err(crate::runtime_error)?;
            for &index in &path {
                if stats.steps == limits.max_steps {
                    stats.exhausted = Some("max_steps");
                    return Ok(None);
                }
                stats.steps += 1;
                if !run.step(choices[index as usize].clone()) {
                    return Err(diverged(path.len()));
                }
            }
        }
        let parent = engine(&mut run)
            .fast_snapshot()
            .map_err(crate::runtime_error)?;
        for (index, input) in choices.iter().enumerate() {
            if stats.steps == limits.max_steps {
                stats.exhausted = Some("max_steps");
                return Ok(None);
            }
            if index > 0 {
                engine(&mut run)
                    .fast_restore(&parent)
                    .map_err(crate::runtime_error)?;
            }
            if run.runtime.state_hash().map_err(crate::runtime_error)? != parent_hash {
                return Err(diverged(path.len()));
            }
            stats.steps += 1;
            let mut next = path.clone();
            next.push(index as u8);
            if !run.step(input.clone()) {
                return Ok(Some(Witness {
                    tape: generated(choices, &next),
                    failure: Failure::Fault(run.fault.unwrap()),
                }));
            }
            let hash = run.runtime.state_hash().map_err(crate::runtime_error)?;
            if !visited.insert((next.len(), hash.clone())) {
                stats.merged += 1;
                continue;
            }
            if stats.states == limits.max_states {
                stats.exhausted = Some("max_states");
                return Ok(None);
            }
            let leaf = next.len() == depth;
            if let Some(failure) = check(&run, &case.request, next.len() as u32, leaf, stats)? {
                return Ok(Some(Witness {
                    tape: generated(choices, &next),
                    failure,
                }));
            }
            if !leaf {
                queue.push_back((next, hash));
            }
        }
    }
    Ok(None)
}

fn diverged(at: usize) -> CliError {
    CliError::new(
        "exploration_divergence",
        "A reconstructed search state diverged",
        json!({"input_boundary":at}),
    )
}

/// Validate a complete recording, including every hash after the first
/// gameplay failure. Use the same pass for search so that a small budget
/// cannot trigger an unaccounted full execution.
fn recorded(
    case: &PreparedScenario,
    tape: Tape,
    limits: Limits,
    stats: &mut Stats,
) -> Result<Option<Witness>, CliError> {
    let request = &case.request;
    let restored_steps = |n: u32| request.checkpoint_at.map_or(0, |at| n.saturating_sub(at));
    if request.ticks + 1 > limits.max_states {
        stats.exhausted = Some("max_states");
        return Ok(None);
    }
    if request.ticks + restored_steps(request.ticks) > limits.max_steps {
        stats.exhausted = Some("max_steps");
        return Ok(None);
    }
    let (run, continuation, save) = case.drive_observed(false, &mut |boundary, _| {
        stats.states += 1;
        stats.deepest_boundary = boundary;
        Ok(())
    })?;
    let original = case.finalize_full(run, continuation, save)?;
    let fault = &original["fault"];
    let restored = &original["continuation"];
    // A matching restore can fail the same final assertion as the original.
    // The continuation's overall pass flag includes those assertions.
    if (request
        .playtest
        .as_ref()
        .is_some_and(|p| p.hashes.is_some())
        && !fault.is_null())
        || !restored["fault"].is_null()
        || !original["invariants"]["restore_divergence"].is_null()
        || (request.checkpoint_at.is_some()
            && fault.is_null()
            && (!semantic_equal(&original["snapshot"], &restored["restored_snapshot"])
                || restored["invariant_states_match"] == false))
    {
        return Err(CliError::new(
            "exploration_divergence",
            "Original recording or save continuation diverged",
            json!({"fault":fault,"restored_fault":restored["fault"],
                "restore_divergence":original["invariants"]["restore_divergence"]}),
        ));
    }
    let last = stats.deepest_boundary;
    stats.steps = last + restored_steps(last) + u32::from(!fault.is_null() && last < request.ticks);
    stats.invariant_checks = original["invariants"]["checks"].as_u64().unwrap_or(0) as u32;
    let first = &original["invariants"]["first_failure"];
    if let Some(at) = first["input_boundary"].as_u64() {
        return Ok(Some(Witness {
            tape: tape.prefix(at as usize),
            failure: Failure::Invariant(first.clone()),
        }));
    }
    if !fault.is_null() {
        return Ok(Some(Witness {
            tape: tape.prefix((last + 1).min(request.ticks) as usize),
            failure: Failure::Fault(fault.clone()),
        }));
    }
    stats.completed_tapes = 1;
    Ok(original["assertions"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .find(|(_, row)| row["passed"] != true)
        .map(|(i, row)| Witness {
            tape,
            failure: Failure::Assertion(i, row.clone()),
        }))
}

pub(super) fn find(
    case: &PreparedScenario,
    search: &Search,
    limits: Limits,
    stats: &mut Stats,
) -> Result<Option<Witness>, CliError> {
    let mut initial = case.start()?;
    for frame in search.choices().unwrap_or(&case.request.actions) {
        engine(&mut initial)
            .validate_input_actions(frame)
            .map_err(|reason| CliError::new("invalid_actions", reason, json!({})))?;
    }
    drop(initial);
    match search {
        Search::Exhaustive { choices } => breadth_first(case, choices, limits, stats),
        Search::Random {
            choices,
            runs,
            seed,
        } => {
            let mut rng = RandomStream::seeded(*seed);
            let size = NonZeroU32::new(choices.len() as u32).unwrap();
            for _ in 0..*runs {
                let path: Vec<_> = (0..case.request.ticks)
                    .map(|_| rng.below(size) as u8)
                    .collect();
                let result = trial(case, &generated(choices, &path), limits, stats)?;
                if result.is_some() || stats.exhausted.is_some() {
                    return Ok(result);
                }
            }
            Ok(None)
        }
        Search::Replay {} => {
            let request = &case.request;
            let recording = request.playtest.as_ref();
            let mut frames = request.actions.clone();
            frames.resize_with(request.ticks as usize, InputState::default);
            let pauses = recording.map(|p| p.pauses.clone()).unwrap_or_default();
            let tape = Tape { frames, pauses };
            if recording.is_some_and(|p| p.hashes.is_some()) || request.checkpoint_at.is_some() {
                recorded(case, tape, limits, stats)
            } else {
                trial(case, &tape, limits, stats)
            }
        }
    }
}
