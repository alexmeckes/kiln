//! A deterministic, budgeted reducer. A failed invariant can move earlier.
//! A final assertion keeps its original horizon. Generated inputs always stay
//! in the caller's alphabet, including when no idle action was offered.
use super::*;

const MAX_REDUCTION_STEPS: u32 = 32_768;

struct Reducer<'a> {
    case: &'a PreparedScenario,
    best: Witness,
    attempts: u32,
    steps: u32,
    accepted: u32,
    max_attempts: u32,
}

fn cost(frame: &InputState) -> usize {
    frame.actions.len() + frame.messages.len()
}

impl Reducer<'_> {
    fn done(&self) -> bool {
        self.attempts >= self.max_attempts
            || self.steps + self.best.tape.frames.len() as u32 > MAX_REDUCTION_STEPS
    }

    fn attempt(&mut self, tape: Tape) -> Result<bool, CliError> {
        self.attempts += 1;
        let mut stats = Stats::default();
        let result = search::trial(self.case, &tape, Limits::default(), &mut stats)?;
        self.steps += stats.steps;
        if let Some(found) = result
            && self.best.failure.matches(&found.failure)
        {
            self.best = found;
            self.accepted += 1;
            return Ok(true);
        }
        Ok(false)
    }

    fn delete_chunks(&mut self) -> Result<(), CliError> {
        let mut parts = 2;
        while !self.done() {
            let n = self.best.tape.frames.len();
            if n == 0 {
                break;
            }
            let width = n.div_ceil(parts);
            let mut changed = false;
            for from in (0..n).step_by(width) {
                if self.done() {
                    break;
                }
                let end = (from + width).min(n);
                // Deleting either of two identical adjacent holds yields the
                // same tape. With pauses the remapped controls may differ.
                if from >= width
                    && end - from == width
                    && self.best.tape.pauses.is_empty()
                    && self.best.tape.frames[from - width..from] == self.best.tape.frames[from..end]
                {
                    continue;
                }
                let mut candidate = self.best.tape.clone();
                candidate.frames.drain(from..end);
                // Preserve the order of toggles even if their boundaries coalesce.
                for pause in &mut candidate.pauses {
                    pause.at -= (pause.at.min(end as u32)).saturating_sub(from as u32);
                }
                if self.attempt(candidate)? {
                    parts = parts.saturating_sub(1).max(2);
                    changed = true;
                    break;
                }
            }
            if !changed {
                if parts >= n {
                    break;
                }
                parts = (parts * 2).min(n);
            }
        }
        Ok(())
    }

    fn simplify(&mut self, choices: Option<&[InputState]>) -> Result<(), CliError> {
        let mut i = 0;
        while !self.done() && i < self.best.tape.frames.len() {
            let old = self.best.tape.frames[i].clone();
            if cost(&old) == 0 {
                i += 1;
                continue;
            }
            let mut candidates = Vec::new();
            if let Some(choices) = choices {
                candidates.extend(choices.iter().filter(|c| cost(c) < cost(&old)).cloned());
                candidates.sort_by_key(cost);
            } else {
                candidates.push(InputState::default());
                if cost(&old) > 1 {
                    for key in old.actions.keys() {
                        let mut next = old.clone();
                        next.actions.remove(key);
                        candidates.push(next);
                    }
                    for j in 0..old.messages.len() {
                        let mut next = old.clone();
                        next.messages.remove(j);
                        candidates.push(next);
                    }
                }
            }
            let mut changed = false;
            for next in candidates {
                if self.done() {
                    break;
                }
                let mut candidate = self.best.tape.clone();
                candidate.frames[i] = next;
                if self.attempt(candidate)? {
                    changed = true;
                    break;
                }
            }
            if !changed {
                i += 1;
            }
        }
        Ok(())
    }
}

pub(super) fn shrink(
    case: &PreparedScenario,
    search: &Search,
    limits: Limits,
    witness: Witness,
) -> Result<(Witness, Value), CliError> {
    let initial_frames = witness.tape.frames.len();
    let mut reducer = Reducer {
        case,
        best: witness,
        attempts: 0,
        steps: 0,
        accepted: 0,
        max_attempts: limits.max_shrinks,
    };
    let fixed_horizon = matches!(reducer.best.failure, Failure::Assertion(..));
    // Breadth-first traversal has already ruled out every shorter failure.
    let can_delete = !fixed_horizon && !matches!(search, Search::Exhaustive { .. });
    if can_delete {
        reducer.delete_chunks()?;
    }
    let accepted = reducer.accepted;
    reducer.simplify(search.choices())?;
    if can_delete && reducer.accepted > accepted {
        reducer.delete_chunks()?;
    }
    let report = json!({"first_failure_frames":initial_frames,"reduced_frames":reducer.best.tape.frames.len(),
        "attempts":reducer.attempts,"accepted":reducer.accepted,"steps":reducer.steps,
        "max_steps":MAX_REDUCTION_STEPS,"budget_reached":reducer.done(),"fixed_horizon":fixed_horizon});
    Ok((reducer.best, report))
}
