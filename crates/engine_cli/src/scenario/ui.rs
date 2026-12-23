//! Read-only live UI evidence; the shared feature solver owns all geometry.
use super::{
    Assertion, ScenarioRequest, ScenarioRuntime, evaluate_assertions, validate_assertions,
};
use crate::CliError;
use engine_features::UiLayoutRequest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MAX_OBSERVATIONS: usize = 16;
pub const MAX_ASSERTIONS: usize = 128;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UiObservation {
    pub at: u32,
    pub viewport: [f32; 2],
    #[serde(default)]
    pub scroll: BTreeMap<String, [f32; 2]>,
    pub assertions: Vec<Assertion>,
}

impl UiObservation {
    fn query(&self) -> UiLayoutRequest {
        UiLayoutRequest {
            device: None,
            viewport: self.viewport,
            scroll: self.scroll.clone(),
        }
    }
}

pub(super) fn validate(request: &ScenarioRequest) -> Result<(), CliError> {
    let observations = &request.ui_observations;
    if observations.is_empty() {
        return Ok(());
    }
    if observations.len() > MAX_OBSERVATIONS
        || observations
            .iter()
            .map(|o| o.assertions.len())
            .sum::<usize>()
            > MAX_ASSERTIONS
        || encoded_serialize_bytes(observations)? > MAX_REQUEST_BYTES
    {
        return Err(CliError::new(
            "ui_observation_limit",
            "Use at most 16 live UI observations, 128 combined UI assertions and 64 KiB of observation requests",
            json!({"max_observations":MAX_OBSERVATIONS,"max_assertions":MAX_ASSERTIONS,"max_request_bytes":MAX_REQUEST_BYTES}),
        ));
    }
    for (index, observation) in observations.iter().enumerate() {
        if observation.at > request.ticks {
            return Err(CliError::new(
                "ui_observation_invalid",
                "UI observation boundary must be within 0..ticks",
                json!({"index":index,"at":observation.at,"ticks":request.ticks}),
            ));
        }
        observation.query().validate().map_err(|message| {
            CliError::new("ui_observation_invalid", message, json!({"index":index}))
        })?;
        validate_assertions(&observation.assertions)?;
    }
    Ok(())
}

pub(super) fn observe(
    runtime: &ScenarioRuntime,
    request: &ScenarioRequest,
    boundary: u32,
    rows: &mut Vec<Value>,
    bytes: &mut usize,
) -> Result<(), CliError> {
    if request.ui_observations.is_empty() {
        return Ok(());
    }
    for (index, observation) in request
        .ui_observations
        .iter()
        .enumerate()
        .filter(|(_, o)| o.at == boundary)
    {
        let engine = match runtime {
            ScenarioRuntime::Scene(simulation) => simulation.engine(),
            ScenarioRuntime::Session(session) => session.active().engine(),
        };
        let report = engine_features::resolve_world_ui_layout(engine.world(), &observation.query())
            .map_err(|message| {
                CliError::new(
                    "ui_observation_invalid",
                    message,
                    json!({"index":index,"at":boundary}),
                )
            })?;
        // Match Wasm's exact promoted f32 values, as authored UI queries do.
        let layout = serde_json::to_value(report).map_err(crate::serialization_error)?;
        let assertions = evaluate_assertions(&layout, &observation.assertions, false);
        let row = json!({"index":index,"at":boundary,"tick":engine.tick(),"layout":layout,"passed":assertions.iter().all(|a| a["passed"] == true),"assertions":assertions});
        retain(rows, row, bytes)?;
    }
    Ok(())
}

fn encoded_serialize_bytes<T: Serialize + ?Sized>(value: &T) -> Result<usize, CliError> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).map_err(crate::serialization_error)?;
    Ok(counter.0)
}

fn retain(rows: &mut Vec<Value>, row: Value, bytes: &mut usize) -> Result<(), CliError> {
    let next = bytes
        .saturating_add(super::response::encoded_bytes(&row)?)
        .saturating_add(1);
    if next > MAX_RESPONSE_BYTES {
        return Err(CliError::new(
            "ui_observation_response_limit",
            "Combined original and restored UI observations exceed 8 MiB; request fewer observations",
            json!({"index":row["index"],"max_response_bytes":MAX_RESPONSE_BYTES}),
        ));
    }
    *bytes = next;
    rows.push(row);
    Ok(())
}

pub(super) fn finish(
    result: &mut Value,
    request: &ScenarioRequest,
    first_boundary: u32,
    mut rows: Vec<Value>,
) -> bool {
    if request.ui_observations.is_empty() {
        return true;
    }
    // Execution follows time; evidence retains the author's requested ordering.
    rows.sort_by_key(|row| row["index"].as_u64().unwrap());
    let requested = request
        .ui_observations
        .iter()
        .filter(|o| o.at >= first_boundary)
        .count();
    let passed = rows.iter().filter(|row| row["passed"] == true).count();
    let missing = requested.saturating_sub(rows.len());
    result["ui_observation_summary"] = json!({"requested":requested,"observed":rows.len(),"passed":passed,"failed":rows.len()-passed,"missing":missing});
    let success = missing == 0 && passed == requested;
    result["ui_observations"] = Value::Array(rows);
    success
}

pub(super) fn continuation_matches(original: &Value, restored: &Value, checkpoint: u32) -> bool {
    let eligible = original
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["at"].as_u64().unwrap() >= u64::from(checkpoint));
    if eligible.clone().eq(restored.as_array().unwrap()) {
        return true;
    }
    // Keep the full-array numeric comparison for equivalent JSON number spellings.
    super::semantic_equal(&Value::Array(eligible.cloned().collect()), restored)
}

#[cfg(feature = "full-cli")]
pub(super) fn request_schema(assertions: Value) -> Value {
    json!({"type":"array","maxItems":MAX_OBSERVATIONS,"description":"Read-only live UI at input boundaries after pause controls and checkpoint creation, before the next input. Request order is retained; total UI assertions <=128 and encoded observation requests <=64 KiB. Combined original/restored evidence <=8 MiB. Queries use shared layout without host camera projections.","items":{
        "type":"object","additionalProperties":false,"required":["at","viewport","assertions"],"properties":{
            "at":{"type":"integer","minimum":0,"maximum":100000,"description":"Input boundary in 0..ticks, independent of the simulation tick while paused"},
            "viewport":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":1,"maximum":32768}},
            "scroll":{"type":"object","maxProperties":256,"description":"Live scroll-container UUID to requested [x,y] CSS pixels, each finite and within ±1000000000; clamped to content bounds","additionalProperties":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":-1000000000,"maximum":1000000000}}},
            "assertions":assertions
        }
    }})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_matches_only_the_requested_suffix_in_author_order() {
        let original = json!([{"at":3,"x":1},{"at":0},{"at":2}]);
        let restored = json!([{"at":3,"x":1.0},{"at":2}]);
        assert!(continuation_matches(&original, &restored, 2));
        assert!(!continuation_matches(&original, &json!([{"at":2}]), 2));
        assert!(!continuation_matches(
            &original,
            &json!([{"at":2},{"at":3,"x":1}]),
            2
        ));
        assert!(continuation_matches(&original, &json!([]), 4));
    }

    #[test]
    fn evidence_budget_is_shared_and_rejects_without_retaining_a_partial_row() {
        let mut bytes = MAX_RESPONSE_BYTES - 4;
        let mut original = vec![];
        retain(&mut original, json!(0), &mut bytes).unwrap();
        let mut restored = vec![];
        let error = retain(
            &mut restored,
            json!({"index":3,"layout":"large"}),
            &mut bytes,
        )
        .unwrap_err();
        assert_eq!(error.code, "ui_observation_response_limit");
        assert_eq!(original, vec![json!(0)]);
        assert!(restored.is_empty());
        assert_eq!(bytes, MAX_RESPONSE_BYTES - 2);
    }

    #[test]
    fn shared_request_validation_rejects_nonfinite_dimensions_and_scroll_before_execution() {
        for query in [
            UiLayoutRequest {
                device: None,
                viewport: [f32::NAN, 10.],
                scroll: BTreeMap::new(),
            },
            UiLayoutRequest {
                device: None,
                viewport: [10., 10.],
                scroll: BTreeMap::from([("id".into(), [f32::INFINITY, 0.])]),
            },
        ] {
            assert!(query.validate().is_err());
        }
    }
}
