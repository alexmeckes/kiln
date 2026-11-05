//! Resolve an isolated mock host once. Only the recorded logical frames cross the save
//! boundary or run in Wasm, so host storage and the provider never become game state.
use super::{CliError, PreparedScenario, ScenarioMode, ScenarioRequest, ScenarioRuntime};
use engine_platform_host::{
    bindings::{Bindings, Channel},
    mock::{BoundaryHistory, MockHost, MockPolicy, drive},
};
use serde_json::{Value, json};

fn invalid(message: impl std::fmt::Display) -> CliError {
    CliError::new("scenario_platform", message.to_string(), json!({}))
}

pub(super) fn validate(request: &ScenarioRequest) -> Result<(), CliError> {
    let Some(policy) = &request.platform else {
        return Ok(());
    };
    if request.mode != ScenarioMode::Scene
        || request.ticks > 3600
        || request.playtest.is_some()
        || request.device_inputs.is_some()
    {
        return Err(invalid(
            "Mock platform scenarios require one scene and at most 3600 logical input frames",
        ));
    }
    if request
        .actions
        .iter()
        .flat_map(|input| &input.messages)
        .any(|message| message.channel == "engine.platform@1")
    {
        return Err(invalid(
            "Use either a mock policy or recorded platform messages",
        ));
    }
    if policy.to_json().len() > 1024 * 1024 {
        return Err(invalid("Mock policy exceeds 1 MiB"));
    }
    policy.validate().map_err(invalid)
}

impl PreparedScenario {
    pub(super) fn resolve_platform(&self, policy: &MockPolicy) -> Result<(Self, Value), CliError> {
        let mut run = self.start()?;
        let ScenarioRuntime::Scene(simulation) = &run.runtime else {
            return Err(invalid("Mock platform scenarios require a scene"));
        };
        let mut host =
            MockHost::new(policy.clone(), Bindings::default(), Channel::Lab).map_err(invalid)?;
        host.attach_cold(simulation.engine()).map_err(invalid)?;
        let mut frames = Vec::with_capacity(self.request.ticks as usize);
        let mut history = Vec::new();
        let mut tape_bytes = 0;
        let mut history_bytes = 0;
        let mut observations = BoundaryHistory::default();
        for index in 0..self.request.ticks as usize {
            let ScenarioRuntime::Scene(simulation) = &mut run.runtime else {
                unreachable!()
            };
            let mut input = self.request.actions.get(index).cloned().unwrap_or_default();
            let report = drive(
                simulation.engine_mut(),
                &mut host,
                1,
                std::slice::from_ref(&input),
            )
            .map_err(|error| {
                CliError::new(
                    "scenario_platform",
                    error.to_string(),
                    json!({"frame":index}),
                )
            })?;
            if let Some((_, messages)) = report.injected.into_iter().next() {
                input.messages.extend(messages);
            }
            tape_bytes += serde_json::to_vec(&input)
                .map_err(crate::serialization_error)?
                .len();
            if tape_bytes > 16 * 1024 * 1024 {
                return Err(invalid("Resolved platform input exceeds 16 MiB"));
            }
            frames.push(input);
            let changes = observations.changes(simulation.engine());
            if !changes.is_empty()
                || !report.dispatched.is_empty()
                || !report.effects.is_empty()
                || !report.receipts_seen.is_empty()
            {
                let row = json!({"frame":index,"changes":changes,"dispatched":report.dispatched,"effects":report.effects,"receipts":report.receipts_seen});
                history_bytes += serde_json::to_vec(&row)
                    .map_err(crate::serialization_error)?
                    .len();
                if history_bytes > 1024 * 1024 {
                    return Err(invalid("Platform evidence exceeds 1 MiB"));
                }
                history.push(row);
            }
            run.admit_pages().map_err(|fault| {
                CliError::new("chunk_pages", "Platform scene page admission failed", fault)
            })?;
        }
        let ScenarioRuntime::Scene(simulation) = run.runtime else {
            unreachable!()
        };
        let state_hash = simulation
            .engine()
            .snapshot()
            .map_err(crate::runtime_error)?
            .state_hash;
        let mut resolved = self.clone();
        resolved.request.platform = None;
        resolved.request.actions = frames;
        Ok((
            resolved,
            json!({"state_hash":state_hash,"history":history,"host_log":host.host().host_log()}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_mixed_inputs_unsupported_modes_and_invalid_policy() {
        for (field, value) in [
            ("mode", json!("session")),
            ("ticks", json!(3601)),
            ("playtest", json!({})),
            ("device_inputs", json!([])),
            ("platform", json!({"provider":"live"})),
            (
                "actions",
                json!([{"actions":{},"messages":[{"entity":"00000000-0000-0000-0000-000000000000","channel":"engine.platform@1","payload":{}}]}]),
            ),
        ] {
            let mut request = json!({"path":"scene.json","ticks":1,"assertions":[],"platform":{}});
            request[field] = value;
            let request = serde_json::from_value(request).unwrap();
            assert!(validate(&request).is_err(), "{field}");
        }
    }
}
