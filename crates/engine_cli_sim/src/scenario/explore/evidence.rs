//! Verify both artifacts after a JSON round trip with the public driver.
//! The regression is intended to turn green after a fix. Only the exact
//! replay pins the old boundary hashes.
use super::*;

fn mismatch() -> CliError {
    CliError::new(
        "exploration_divergence",
        "The reduced counterexample could not be reproduced through the scenario driver",
        json!({}),
    )
}

fn round_trip(
    case: &PreparedScenario,
    request: &ScenarioRequest,
) -> Result<(PreparedScenario, Value), CliError> {
    let value = wire_value(request)?;
    let request = serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
    validate_request(&request)?;
    let mut proof = case.clone();
    proof.request = request;
    // Exercise the normal fresh constructor, independently of search caches.
    proof.batch_scene = None;
    Ok((proof, value))
}

fn equals(path: &str, value: Value) -> Assertion {
    Assertion {
        path: path.into(),
        op: Operator::Eq,
        value: Some(value),
        other: None,
        numeric: None,
    }
}

fn explain(
    case: &PreparedScenario,
    replay: &ScenarioRequest,
    path: &str,
) -> Result<Value, CliError> {
    let ScenarioSource::Scene(scene) = case.source() else {
        unreachable!()
    };
    let query = crate::why::ExplainQuery {
        target_tick: u64::from(replay.ticks),
        pointer: path,
        lookback: 120,
        depth: 2,
    };
    let result = crate::why::explain_recorded_scene(
        scene,
        replay.seed,
        &replay.actions,
        None,
        replay.playtest.as_ref(),
        query,
    );
    match result {
        Ok(why) if response::encoded_bytes(&why)? <= 16 * 1024 => Ok(why),
        Ok(why) => Ok(
            json!({"status":why["status"],"changed_at_tick":why["changed_at_tick"],
            "target_pointer":path,"writer":why["writer"],"truncated":true}),
        ),
        Err(e) => Ok(json!({"status":"unavailable","code":e.code,"target_pointer":path})),
    }
}

pub(super) fn verify(case: &PreparedScenario, witness: Witness) -> Result<Value, CliError> {
    let Witness { tape, failure } = witness;
    let mut regression = case.request.clone();
    regression.actions = tape.frames;
    regression.ticks = regression.actions.len() as u32;
    regression.checkpoint_at = None;
    let checkpoint = regression.playtest.take().and_then(|p| p.checkpoint);
    if !tape.pauses.is_empty() || checkpoint.is_some() {
        regression.playtest = Some(PlaytestScenario {
            checkpoint,
            pauses: tape.pauses,
            hashes: None,
        });
    }
    regression
        .invariants
        .retain(|rule| matches!(&failure,Failure::Invariant(first) if first["name"] == rule.name));
    regression.assertions = vec![match &failure {
        Failure::Assertion(i, _) => case.request.assertions[*i].clone(),
        _ => equals("/fault", Value::Null),
    }];
    let (proof, regression_value) = round_trip(case, &regression)?;
    let mut hashes = Vec::new();
    let result = proof.execute_observed(&mut |_, runtime| {
        hashes.push(runtime.state_hash().map_err(crate::runtime_error)?);
        Ok(())
    })?;
    let actual = if !result["fault"].is_null() {
        Failure::Fault(result["fault"].clone())
    } else if !result["invariants"]["first_failure"].is_null() {
        Failure::Invariant(result["invariants"]["first_failure"].clone())
    } else if let Failure::Assertion(i, _) = &failure {
        Failure::Assertion(*i, result["assertions"][0].clone())
    } else {
        return Err(mismatch());
    };
    let is_fault = matches!(failure, Failure::Fault(_));
    let n = regression.ticks;
    if result["passed"] != false
        || !failure.matches(&actual)
        || hashes.len() != n as usize + usize::from(!is_fault)
        || matches!(&actual,Failure::Invariant(row) if row["input_boundary"] != n)
    {
        return Err(mismatch());
    }
    // A faulting step has no valid post-state. Export a verified prefix
    // plus its attempted input in the regression, never invent a final hash.
    let mut replay = regression;
    let attempted = if is_fault {
        replay.ticks -= 1;
        replay.actions.pop()
    } else {
        None
    };
    let last = hashes.last().ok_or_else(mismatch)?.clone();
    replay.invariants.clear();
    replay.assertions = vec![equals("/state_hash", json!(last))];
    replay.checkpoint_at = Some(replay.ticks / 2);
    let controls = replay.playtest.get_or_insert_with(|| PlaytestScenario {
        checkpoint: None,
        hashes: None,
        pauses: vec![],
    });
    controls.hashes = Some(hashes);
    controls.pauses.retain(|p| p.at <= replay.ticks);
    let (exact, replay_value) = round_trip(case, &replay)?;
    let verified = exact.execute()?;
    if verified["passed"] != true
        || verified["continuation"]["passed"] != true
        || verified["state_hash"] != last
    {
        return Err(mismatch());
    }
    let (mut detail, pointer) = match &actual {
        Failure::Invariant(row) => (row.clone(), row["assertion"]["path"].as_str()),
        Failure::Assertion(index, row) => (
            json!({"assertion_index":index,"assertion":row}),
            row["path"].as_str(),
        ),
        Failure::Fault(fault) => (json!({"fault":fault}), None),
    };
    let why = pointer
        .map(|path| explain(case, &exact.request, path))
        .transpose()?;
    if response::encoded_bytes(&detail)? > 16 * 1024 {
        detail = json!({"path":pointer,"truncated":true});
    }
    Ok(
        json!({"kind":failure.kind(),"input_boundary":n,"detail":detail,
        "replay":replay_value,"regression":regression_value,
        "verified":{"regression_failed":true,"replay_passed":true,"continuation_passed":true,
            "replayed_inputs":replay.ticks,"final_state_hash":last},
        "faulting_input":attempted,"why":why}),
    )
}
