//! The scenario `platform` section: the shared `PlatformHost` in Mock mode around every
//! input frame, and the resolved tape it produces.
//!
//! One execution has two passes. The mock pass steps the application through
//! [`ScenarioRun::step`] (page admission and fault handling stay the ordinary path's) with
//! the mock host composing each frame, and records every composed frame. The resolved tape
//! is those frames with the mock removed: the authored request with `platform` dropped and
//! `actions` replaced by the composed frames. Assertions, `checkpoint_at` continuation and
//! native/Wasm parity all run on that tape through the ordinary [`PreparedScenario`] path,
//! and the mock pass's final snapshot must equal the resolved run's. The mock is therefore
//! only a tape generator, and a divergence fails the scenario.
use super::{PreparedScenario, ScenarioRequest, ScenarioRuntime};
#[cfg(feature = "platform-mock")]
use super::{ScenarioMode, ScenarioRun, semantic_equal, validate_request};
use crate::CliError;
#[cfg(feature = "platform-mock")]
use crate::serialization_error;
#[cfg(feature = "platform-mock")]
use engine_core::{Engine, InputState, input_contexts::CAPTURE_RESET};
#[cfg(feature = "platform-mock")]
use engine_platform::{PLATFORM_CHANNEL, state::PlatformState, wire::PreviousExit};
#[cfg(feature = "platform-mock")]
use engine_platform_host::{
    LaunchInfo,
    bindings::{Bindings, Channel},
    mock::{MockCall, MockHost, MockPolicy},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(feature = "platform-mock")]
use std::collections::BTreeMap;

#[cfg(feature = "platform-mock")]
const MAX_POLICY_BYTES: usize = 256 * 1024;
#[cfg(feature = "platform-mock")]
const MAX_EFFECTS: usize = 128;
#[cfg(feature = "platform-mock")]
const MAX_RECEIPTS: usize = 32;
#[cfg(feature = "platform-mock")]
const MAX_DISPATCHED: usize = 256;
#[cfg(feature = "platform-mock")]
const MAX_REQUESTS: usize = 64;
#[cfg(feature = "platform-mock")]
const MAX_INBOX_HISTORY: usize = 128;

/// `ScenarioRequest.platform`. The policy and bindings stay JSON here so that every shape
/// error is an `invalid_platform_scenario` at admission rather than a transport error.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformScenario {
    /// A `MockPolicy` (`docs/platform-services.md`), at most 256 KiB.
    pub policy: Value,
    /// The `platform.toml` model as JSON. Absent means `Bindings::default()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bindings: Option<Value>,
    /// `lab` (default) or `panel`: both use published test units.
    #[serde(default = "default_channel")]
    pub channel: String,
}
fn default_channel() -> String {
    "lab".into()
}

/// The request schema of the `platform` property.
#[cfg(feature = "full")]
pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["policy"],
        "description":"Runs the mock platform host around every input frame (scene mode only; refused with playtest and device_inputs). The result carries resolved_request (compact output: resolved_request_sha256 and platform_summary); assertions, checkpoint_at and native/Wasm parity run on that tape. actions must not carry engine.platform@1 messages. See docs/scenario-inputs.md.",
        "properties":{
            "policy":{"type":"object","description":"A MockPolicy (docs/platform-services.md), at most 256 KiB."},
            "bindings":{"type":"object","description":"The platform.toml bindings model as JSON. Omitted means Bindings::default(); with host.platform ios or android every ads.show and purchases.buy is rejected unless bindings cover it."},
            "channel":{"enum":["lab","panel"],"default":"lab"}}})
}

#[cfg(not(feature = "platform-mock"))]
pub(super) fn validate(request: &ScenarioRequest) -> Result<(), CliError> {
    if request.platform.is_some() {
        return Err(CliError::new(
            "platform_worker_unsupported",
            "Platform mock scenarios require engine_cli's platform-mock feature",
            json!({}),
        ));
    }
    Ok(())
}

#[cfg(not(feature = "platform-mock"))]
pub(super) fn execute(
    _prepared: &PreparedScenario,
    _platform: &PlatformScenario,
    _observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
) -> Result<Value, CliError> {
    Err(CliError::new(
        "platform_worker_unsupported",
        "Platform mock scenarios require engine_cli's platform-mock feature",
        json!({}),
    ))
}

#[cfg(feature = "platform-mock")]
pub use mock_runtime::Admitted;
#[cfg(feature = "platform-mock")]
pub(super) use mock_runtime::{execute, validate};

#[cfg(feature = "platform-mock")]
mod mock_runtime {
    use super::*;

    pub struct Admitted {
        pub policy: MockPolicy,
        pub bindings: Bindings,
        pub channel: Channel,
    }

    fn invalid(message: impl Into<String>, details: Value) -> CliError {
        CliError::new("invalid_platform_scenario", message, details)
    }

    impl PlatformScenario {
        pub fn admit(&self) -> Result<Admitted, CliError> {
            let bytes = serde_json::to_vec(&self.policy).map_err(serialization_error)?;
            if bytes.len() > MAX_POLICY_BYTES {
                return Err(invalid(
                    "platform.policy is larger than 256 KiB",
                    json!({"field":"policy","bytes":bytes.len()}),
                ));
            }
            let policy = MockPolicy::from_json(&bytes)
                .map_err(|error| invalid(error.to_string(), json!({"field":"policy"})))?;
            let bindings = match &self.bindings {
                None => Bindings::default(),
                Some(value) => serde_json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string(), json!({"field":"bindings"})))?,
            };
            let channel = match self.channel.as_str() {
                "lab" => Channel::Lab,
                "panel" => Channel::Panel,
                other => {
                    return Err(invalid(
                        "platform.channel must be \"lab\" or \"panel\"",
                        json!({"field":"channel","actual":other}),
                    ));
                }
            };
            Ok(Admitted {
                policy,
                bindings,
                channel,
            })
        }
    }

    /// The admission refusals of a request that carries `platform`.
    pub(crate) fn validate(request: &ScenarioRequest) -> Result<(), CliError> {
        let Some(platform) = &request.platform else {
            return Ok(());
        };
        if request.playtest.is_some() {
            return Err(invalid(
                "platform cannot be combined with playtest: a recorded tape already carries its platform messages",
                json!({}),
            ));
        }
        if request.device_inputs.is_some() {
            return Err(invalid(
                "platform cannot be combined with device_inputs: physical frames map through the live world and cannot be merged into actions",
                json!({}),
            ));
        }
        if request.mode != ScenarioMode::Scene {
            return Err(invalid("platform requires mode \"scene\"", json!({})));
        }
        platform.admit()?;
        // The mock owns the platform channel for the whole run.
        if let Some(frame) = request.actions.iter().position(|frame| {
            frame
                .messages
                .iter()
                .any(|message| message.channel == PLATFORM_CHANNEL)
        }) {
            return Err(invalid(
                "actions cannot carry engine.platform@1 messages when platform is set: the mock owns that channel",
                json!({"input_frame":frame}),
            ));
        }
        Ok(())
    }

    fn engine_of(runtime: &ScenarioRuntime) -> &Engine {
        match runtime {
            ScenarioRuntime::Scene(simulation) => simulation.engine(),
            ScenarioRuntime::Session(session) => session.active().engine(),
        }
    }

    fn host_fault(frame: u32, error: impl std::fmt::Display) -> Value {
        json!({"code":"platform_host_error","input_frame":frame,"message":error.to_string()})
    }

    /// What the mock pass collected, per frame.
    #[derive(Default)]
    struct Pass {
        tape: Vec<InputState>,
        injected: usize,
        effects: Vec<Value>,
        dispatched: Vec<Value>,
        receipts: Vec<Value>,
        inbox_history: Vec<Value>,
        /// Every request by id: the request log's entry joined with the outcome of the
        /// `request.result` the driver injected, and the records the world still holds.
        requests: BTreeMap<u64, Value>,
        admission_serial: u64,
        grants: u64,
    }

    /// One frame of the mock pass. A failed step leaves the fault on `run`; an `Err` here is a
    /// mock-pass fault.
    fn frame(
        run: &mut ScenarioRun,
        mock: &mut MockHost,
        request: &ScenarioRequest,
        t: u32,
        pass: &mut Pass,
    ) -> Result<(), Value> {
        let authored = run
            .runtime
            .input_at(request, t as usize)
            .map_err(|error| json!({"code":error.code,"message":error.message,"input_frame":t}))?;
        let (kernel, rest): (Vec<_>, Vec<_>) = authored
            .messages
            .into_iter()
            .partition(|message| message.channel == CAPTURE_RESET);
        let prepared = mock
            .prepare(
                engine_of(&run.runtime),
                InputState {
                    actions: authored.actions,
                    messages: kernel,
                },
            )
            .map_err(|error| host_fault(t, error))?;
        // D9: actions, kernel messages, platform messages, then the authored rest.
        let mut input = prepared.input().clone();
        input.messages.extend(rest);
        if input.validate().is_err() {
            return Err(json!({"code":"platform_lane_overflow","input_frame":t}));
        }
        if run.step(input.clone()) {
            mock.host_mut()
                .after_step(engine_of(&run.runtime).world(), prepared.host_ms)
                .map_err(|error| host_fault(t, error))?;
        } else {
            mock.host_mut().step_failed();
        }
        mock.persist_journal();
        pass.tape.push(input);
        pass.injected += prepared.injected().len();
        for call in mock.handle().take_calls() {
            if let MockCall::Effect(effect) = call
                && let Ok(value) = serde_json::to_value(&effect.effect)
            {
                pass.effects
                    .push(json!({"serial":effect.serial,"effect":value}));
            }
        }
        for logged in mock
            .host()
            .request_log()
            .iter()
            .filter(|logged| logged.host_ms == prepared.host_ms)
        {
            pass.dispatched
                .push(json!({"id":logged.id,"kind":logged.kind,
            "placement":logged.placement,"unit_id":logged.unit_id,"test_unit":logged.test_unit,
            "host_ms":logged.host_ms}));
            pass.requests.entry(logged.id).or_insert_with(|| {
                json!({"id":logged.id,"kind":logged.kind,"placement":logged.placement,
                "unit_id":logged.unit_id,"dispatched_tick":t})
            });
        }
        // A result is injected after its request is logged, in this frame or a later one.
        for message in prepared.injected() {
            if message.payload["kind"] == "request.result"
                && let Some(id) = message.payload["data"]["request"].as_u64()
            {
                let row = pass.requests.entry(id).or_insert_with(|| json!({"id":id}));
                row["outcome"] = message.payload["data"]["outcome"].clone();
                row["result_tick"] = json!(t);
            }
        }
        if let Some(state) = engine_of(&run.runtime).world().resource::<PlatformState>() {
            for receipt in &state.receipts.ring {
                if receipt.boundary == state.boundary
                    && let Ok(value) = serde_json::to_value(receipt)
                {
                    pass.receipts.push(value);
                }
            }
            let serial = state.ledger.admission_serial;
            if serial > pass.admission_serial {
                let admitted = serial - pass.admission_serial;
                pass.grants += admitted;
                pass.inbox_history
                    .push(json!({"tick":t,"admitted":admitted,"admission_serial":serial}));
                pass.admission_serial = serial;
            }
        }
        Ok(())
    }

    /// The newest `max` rows, oldest first, and how many older rows were left out.
    fn newest(mut rows: Vec<Value>, max: usize) -> Value {
        let truncated = rows.len().saturating_sub(max);
        rows.drain(..truncated);
        json!({"items":rows,"truncated":truncated})
    }

    /// The final world's platform tables, read before the mock run is finished. Games take
    /// their results, which drops the world's record, so the records still held (pending or not
    /// yet taken) only add rows the request log and the injected results did not already give.
    fn world_tables(engine: &Engine, requests: &mut BTreeMap<u64, Value>) -> (Value, Value) {
        let Some(state) = engine.world().resource::<PlatformState>() else {
            return (Value::Null, Value::Null);
        };
        for (id, record) in &state.requests.records {
            let row = requests.entry(*id).or_insert_with(|| json!({"id":id}));
            row["kind"] = json!(record.kind().name());
            row["in_world"] = serde_json::to_value(&record.state).unwrap_or(Value::Null);
        }
        // Scenarios have no save cadence, so no commit barrier: purchases stay in the finish
        // queue and rewards are never compacted. This block shows that state.
        let ledger = json!({"admission_serial":state.ledger.admission_serial,
        "transactions":state.ledger.transactions.len(),"finish_queue":state.ledger.finish_queue});
        (
            serde_json::to_value(&state.desired).unwrap_or(Value::Null),
            ledger,
        )
    }

    fn report(
        pass: Pass,
        tables: (Value, Value),
        mock_hash: &Value,
        divergence: Value,
    ) -> (Value, Value) {
        let (desired, ledger) = tables;
        let requests: Vec<Value> = pass.requests.into_values().collect();
        let summary = json!({"requests":requests.len(),"grants":pass.grants,
        "receipts":pass.receipts.len(),"divergence":!divergence.is_null()});
        let platform = json!({
            "requests": newest(requests, MAX_REQUESTS),
            "effects": newest(pass.effects, MAX_EFFECTS),
            "desired": desired,
            "receipts": newest(pass.receipts, MAX_RECEIPTS),
            "inbox_history": newest(pass.inbox_history, MAX_INBOX_HISTORY),
            "dispatched": newest(pass.dispatched, MAX_DISPATCHED),
            "ledger": ledger,
            "injected_messages": pass.injected,
            "mock_hash": mock_hash,
            "divergence": divergence,
        });
        (platform, summary)
    }

    /// The composed frames with consecutive equal, message-free frames held and the empty tail
    /// dropped (frames past the end of `actions` are neutral). The inverse of
    /// `deserialize_actions`.
    fn compact(tape: &[InputState]) -> Vec<Value> {
        let end = tape
            .iter()
            .rposition(|frame| !frame.actions.is_empty() || !frame.messages.is_empty())
            .map_or(0, |last| last + 1);
        let mut groups: Vec<(&InputState, u32)> = Vec::new();
        for frame in &tape[..end] {
            match groups.last_mut() {
                Some((previous, hold))
                    if frame.messages.is_empty() && frame.actions == previous.actions =>
                {
                    *hold += 1;
                }
                _ => groups.push((frame, 1)),
            }
        }
        groups
            .into_iter()
            .map(|(frame, hold)| {
                let mut row = json!({"actions":frame.actions});
                if !frame.messages.is_empty() {
                    row["messages"] = json!(frame.messages);
                }
                if hold > 1 {
                    row["hold"] = json!(hold);
                }
                row
            })
            .collect()
    }

    fn too_large(message: impl Into<String>) -> CliError {
        CliError::new("platform_tape_too_large", message, json!({}))
    }

    /// The resolved request as JSON and as an admitted request.
    fn resolve(
        request: &ScenarioRequest,
        tape: &[InputState],
    ) -> Result<(Value, ScenarioRequest), CliError> {
        let mut resolved = serde_json::to_value(request).map_err(serialization_error)?;
        let object = resolved.as_object_mut().expect("a request is an object");
        object.remove("platform");
        object.insert("actions".into(), Value::Array(compact(tape)));
        let admitted = serde_json::from_value::<ScenarioRequest>(resolved.clone())
            .map_err(|error| too_large(error.to_string()))?;
        validate_request(&admitted)?;
        Ok((resolved, admitted))
    }

    pub(crate) fn execute(
        prepared: &PreparedScenario,
        platform: &PlatformScenario,
        observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        let request = &prepared.request;
        let admitted = platform.admit()?;
        let mut run = prepared.start()?;
        let engine = engine_of(&run.runtime);
        if !engine.host_channels().contains(&PLATFORM_CHANNEL) {
            return Err(CliError::new(
                "platform_unregistered",
                "The installed application registers no engine.platform@1 host channel; install engine_platform",
                json!({"channel":PLATFORM_CHANNEL}),
            ));
        }
        let mut mock = MockHost::new(admitted.policy, admitted.bindings, admitted.channel)
            .map_err(|error| invalid(error.to_string(), json!({})))?;
        mock.attach(
            engine,
            LaunchInfo {
                cold: true,
                from_notification: None,
                previous_exit: PreviousExit::Clean,
                adopted_cloud: false,
            },
        )
        .map_err(|error| invalid(error.to_string(), json!({})))?;

        let mut pass = Pass::default();
        for t in 0..request.ticks {
            if let Err(fault) = frame(&mut run, &mut mock, request, t, &mut pass) {
                run.fault = Some(fault);
            }
            if run.fault.is_some() {
                break;
            }
        }
        let tables = world_tables(engine_of(&run.runtime), &mut pass.requests);
        let mock_result = run.finish(request)?;
        let mock_hash = mock_result["state_hash"].clone();

        // A mock-pass fault is a failed scenario: the mock run's own result carries the fault
        // and every assertion row (all failed), with the platform report and no tape.
        if !mock_result["fault"].is_null() {
            let (platform, summary) = report(pass, tables, &mock_hash, Value::Null);
            let mut result = mock_result;
            result["platform"] = platform;
            result["platform_summary"] = summary;
            return Ok(result);
        }

        let (resolved, readmitted) = resolve(request, &pass.tape)?;
        let resolved_sha = crate::store::json_digest(&resolved)?;
        let mut result = PreparedScenario {
            assets: prepared.assets.clone(),
            request: readmitted,
            source: prepared.source.clone(),
            batch_scene: None,
            metadata: prepared.metadata.clone(),
            validation: engine_core::ValidationPolicy::Full,
        }
        .execute_observed(observer)?;

        let divergence = if result["state_hash"] == mock_hash
            && semantic_equal(&result["snapshot"], &mock_result["snapshot"])
        {
            Value::Null
        } else {
            let divergence = json!({"code":"platform_mock_divergence",
            "mock":mock_hash,"resolved":result["state_hash"]});
            result["passed"] = json!(false);
            if result["fault"].is_null() {
                result["fault"] = divergence.clone();
            }
            divergence
        };
        let (platform, summary) = report(pass, tables, &mock_hash, divergence);
        result["platform"] = platform;
        result["platform_summary"] = summary;
        result["resolved_request"] = resolved;
        result["resolved_request_sha256"] = json!(resolved_sha);
        Ok(result)
    }
}
