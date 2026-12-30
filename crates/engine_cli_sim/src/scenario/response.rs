//! Response selection happens only after full assertions and save continuation.
//! Internal profiling/parity consumers retain the complete result.
use crate::CliError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Write;

pub const MAX_COMPACT_BYTES: usize = 64 * 1024;
const MAX_DETAIL_BYTES: usize = 2048;
// Leave room for counters updated after rows are admitted.
const ROW_BUDGET: usize = MAX_COMPACT_BYTES - 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScenarioResponse {
    Full {},
    Compact {
        #[serde(default)]
        paths: Vec<String>,
    },
}

impl ScenarioResponse {
    pub fn validate(&self) -> Result<(), CliError> {
        if let Self::Compact { paths } = self
            && (paths.len() > 32
                || paths.iter().any(|p| {
                    p.len() > 1024
                        || (!p.is_empty() && !p.starts_with('/'))
                        || !super::valid_escapes(p)
                }))
        {
            return Err(CliError::new(
                "invalid_projection",
                "Select at most 32 valid JSON pointers of at most 1024 bytes",
                json!({}),
            ));
        }
        Ok(())
    }
}

// Count without allocating a second serialization of an oversized selected subtree.
pub fn encoded_bytes(value: &Value) -> Result<usize, CliError> {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Counter(0);
    serde_json::to_writer(&mut count, value).map_err(crate::serialization_error)?;
    Ok(count.0)
}

fn copy_detail(row: &mut Value, name: &str, value: &Value) -> Result<(), CliError> {
    let bytes = encoded_bytes(value)?;
    if bytes > MAX_DETAIL_BYTES {
        if row.get("omitted").is_none() {
            row["omitted"] = json!({});
        }
        row["omitted"][name] = json!({"encoded_bytes": bytes});
    } else {
        row[name] = value.clone();
    }
    Ok(())
}

fn compact_fault(fault: &Value) -> Result<Value, CliError> {
    if let Some(fields) = fault.as_object() {
        let mut result = json!({});
        // Faults can contain plugin-owned content. Keep diagnostic addresses bounded.
        for name in [
            "code",
            "message",
            "input_boundary",
            "tick",
            "expected",
            "actual",
        ] {
            if let Some(value) = fields.get(name) {
                copy_detail(&mut result, name, value)?;
            }
        }
        if fields.len() > result.as_object().unwrap().len() {
            result["details_omitted"] = json!(true);
            result["encoded_bytes"] = json!(encoded_bytes(fault)?);
        }
        Ok(result)
    } else if encoded_bytes(fault)? > MAX_DETAIL_BYTES {
        Ok(json!({"details_omitted":true,"encoded_bytes":encoded_bytes(fault)?}))
    } else {
        Ok(fault.clone())
    }
}

/// Exact encoded size between row admissions. Metadata is complete when this
/// budget starts. Only array entries, omission counters and the flag can change
/// until the final omitted-state list receives its separate whole-result check.
struct RowBudget {
    used: usize,
}

impl RowBudget {
    fn admit(
        &mut self,
        result: &mut Value,
        array_path: &str,
        row: Value,
    ) -> Result<bool, CliError> {
        let rows = result
            .pointer_mut(array_path)
            .and_then(Value::as_array_mut)
            .expect("prepared compact result array");
        // JSON array brackets are already counted. A subsequent row adds a comma.
        let additional = encoded_bytes(&row)? + usize::from(!rows.is_empty());
        let fits = self.used.saturating_add(additional) <= ROW_BUDGET;
        let truncated = !fits || row.get("omitted").is_some();
        if fits {
            rows.push(row);
            self.used += additional;
        }
        if truncated && result["response"]["truncated"] == false {
            result["response"]["truncated"] = json!(true);
            self.used -= 1; // JSON true is one byte shorter than false.
        }
        Ok(fits)
    }

    fn increment(&mut self, counter: &mut Value) {
        let previous = counter.as_u64().expect("compact omission count");
        let next = previous + 1;
        if previous > 0 && next.ilog10() > previous.ilog10() {
            self.used += 1;
        }
        *counter = json!(next);
    }
}

fn invalid_evidence(field: &str) -> CliError {
    CliError::new(
        "invalid_scenario_evidence",
        "Cannot project incomplete scenario evidence",
        json!({"field":field}),
    )
}

fn ui_rows(rows: &Value) -> Result<Value, CliError> {
    let rows = rows
        .as_array()
        .ok_or_else(|| invalid_evidence("ui_observations"))?;
    let mut summaries = Vec::with_capacity(rows.len());
    for row in rows {
        let assertions = row["assertions"]
            .as_array()
            .ok_or_else(|| invalid_evidence("ui_observations[].assertions"))?;
        let passed = assertions.iter().filter(|a| a["passed"] == true).count();
        summaries.push(json!({"index":row["index"],"at":row["at"],"tick":row["tick"],"passed":row["passed"],
            "assertion_summary":{"total":assertions.len(),"passed":passed,"failed":assertions.len()-passed},
            "assertions":[],"omitted_assertions":0}));
    }
    Ok(Value::Array(summaries))
}

fn admit_ui_assertions(
    result: &mut Value,
    budget: &mut RowBudget,
    full: &Value,
    pass: bool,
) -> Result<(), CliError> {
    for prefix in ["", "/continuation"] {
        let field = if prefix.is_empty() {
            "ui_observations"
        } else {
            "restored_ui_observations"
        };
        let path = format!("{prefix}/{field}");
        let Some(rows) = full.pointer(&path).and_then(Value::as_array) else {
            continue;
        };
        for (row_index, row) in rows.iter().enumerate() {
            let target = format!("{path}/{row_index}/assertions");
            let omitted = format!("{path}/{row_index}/omitted_assertions");
            for (index, assertion) in row["assertions"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .filter(|(_, a)| a["passed"] == pass)
            {
                let mut detail = json!({"index":index});
                for (name, value) in assertion.as_object().unwrap() {
                    copy_detail(&mut detail, name, value)?;
                }
                if !budget.admit(result, &target, detail)? {
                    budget.increment(result.pointer_mut(&omitted).expect("prepared UI counter"));
                    budget.increment(&mut result["response"]["omitted_ui_assertions"]);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn select(full: Value, selection: Option<&ScenarioResponse>) -> Result<Value, CliError> {
    let Some(ScenarioResponse::Compact { paths }) = selection else {
        return Ok(full);
    };
    compact_result(&full, paths)
}

pub fn compact_result(full: &Value, paths: &[String]) -> Result<Value, CliError> {
    compact_result_with_fields(full, None, paths)
}

pub fn compact_result_with_fields(
    full: &Value,
    preselected_fields: Option<&[(String, Option<Value>)]>,
    paths: &[String],
) -> Result<Value, CliError> {
    let assertions = full["assertions"]
        .as_array()
        .ok_or_else(|| invalid_evidence("assertions"))?;
    let failed = assertions.iter().filter(|a| a["passed"] != true).count();
    let mut result = json!({
        "response":{"mode":"compact","max_encoded_bytes":MAX_COMPACT_BYTES,"detail_max_encoded_bytes":MAX_DETAIL_BYTES,
            "truncated":false,"omitted_assertions":0,"omitted_fields":0},
        "assertion_summary":{"total":assertions.len(),"passed":assertions.len()-failed,"failed":failed},
        "assertions":[],"fields":[],
    });
    for name in [
        "passed",
        "tick",
        "requested_ticks",
        "seed",
        "state_hash",
        "mode",
        "document_revision",
        "scene_revision",
        "world_id",
        "world_revision",
        "platform_summary",
        "resolved_request_sha256",
        "invariants",
    ] {
        if let Some(value) = full.get(name) {
            result[name] = value.clone();
        }
    }
    result["fault"] = compact_fault(&full["fault"])?;
    if !full["fault"].is_null() {
        result["assertion_summary"]["blocked_by_fault"] = json!(true);
    }
    if result["fault"].get("details_omitted").is_some() || result["fault"].get("omitted").is_some()
    {
        result["response"]["truncated"] = json!(true);
    }
    if let Some(continuation) = full.get("continuation") {
        result["continuation"] = json!({"passed":continuation["passed"],
            "checkpoint_at":continuation["checkpoint_at"],"continued_input_frames":continuation["continued_input_frames"],
            "fault":compact_fault(&continuation["fault"])?});
        for key in ["state_matches", "restored_passed", "invariant_states_match"] {
            if let Some(value) = continuation.get(key) {
                result["continuation"][key] = value.clone();
            }
        }
        if result["continuation"]["fault"]
            .get("details_omitted")
            .is_some()
            || result["continuation"]["fault"].get("omitted").is_some()
        {
            result["response"]["truncated"] = json!(true);
        }
    }
    if full.get("ui_observations").is_some() {
        result["ui_observation_summary"] = full["ui_observation_summary"].clone();
        result["ui_observations"] = ui_rows(&full["ui_observations"])?;
        result["response"]["omitted_ui_assertions"] = json!(0);
        if let Some(rows) = full["continuation"].get("restored_ui_observations") {
            result["continuation"]["restored_ui_observations"] = ui_rows(rows)?;
            for name in ["ui_observations_match", "restored_ui_observation_summary"] {
                result["continuation"][name] = full["continuation"][name].clone();
            }
        }
    } else if full
        .pointer("/continuation/restored_ui_observations")
        .is_some()
    {
        return Err(invalid_evidence("ui_observations"));
    }
    // Failures get first use of the budget, then requested observations, then passes.
    // Original indices make this ordering explicit without losing assertion identity.
    let mut budget = RowBudget {
        used: encoded_bytes(&result)?,
    };
    for pass in [false, true] {
        if pass {
            if let Some(fields) = preselected_fields {
                for (path, value) in fields {
                    let mut row = json!({"path":path,"exists":value.is_some()});
                    copy_detail(&mut row, "value", value.as_ref().unwrap_or(&Value::Null))?;
                    if !budget.admit(&mut result, "/fields", row)? {
                        budget.increment(&mut result["response"]["omitted_fields"]);
                    }
                }
            } else {
                for path in paths {
                    let value = full["snapshot"].pointer(path);
                    let mut row = json!({"path":path,"exists":value.is_some()});
                    copy_detail(&mut row, "value", value.unwrap_or(&Value::Null))?;
                    if !budget.admit(&mut result, "/fields", row)? {
                        budget.increment(&mut result["response"]["omitted_fields"]);
                    }
                }
            }
        }
        admit_ui_assertions(&mut result, &mut budget, full, pass)?;
        for (index, assertion) in assertions
            .iter()
            .enumerate()
            .filter(|(_, a)| a["passed"] == pass)
        {
            let mut row = json!({"index":index});
            for (name, value) in assertion.as_object().unwrap() {
                copy_detail(&mut row, name, value)?;
            }
            if !budget.admit(&mut result, "/assertions", row)? {
                budget.increment(&mut result["response"]["omitted_assertions"]);
            }
        }
    }
    result["response"]["omitted_state"] = json!([
        "snapshot",
        "catalog",
        "continuation.save",
        "continuation.restored_snapshot",
        "scenes",
        "session_status"
    ]);
    for name in ["platform", "resolved_request"] {
        if full.get(name).is_some() {
            result["response"]["omitted_state"]
                .as_array_mut()
                .unwrap()
                .push(json!(name));
        }
    }
    if full.get("ui_observations").is_some() {
        result["response"]["omitted_state"]
            .as_array_mut()
            .unwrap()
            .extend([
                json!("ui_observations[].layout"),
                json!("continuation.restored_ui_observations[].layout"),
            ]);
    }
    if encoded_bytes(&result)? > MAX_COMPACT_BYTES {
        return Err(CliError::new(
            "response_limit",
            "Compact metadata exceeds its response bound",
            json!({"maximum":MAX_COMPACT_BYTES}),
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_budget_matches_json_at_the_limit_and_across_counter_widths() {
        let mut result =
            json!({"fields":[],"padding":"","response":{"truncated":false,"omitted_fields":0}});
        let row = json!({"value":"quoted \" 🦀"});
        let padding = ROW_BUDGET - encoded_bytes(&result).unwrap() - encoded_bytes(&row).unwrap();
        result["padding"] = json!("x".repeat(padding));
        let mut budget = RowBudget {
            used: encoded_bytes(&result).unwrap(),
        };
        assert!(budget.admit(&mut result, "/fields", row).unwrap());
        assert_eq!(budget.used, ROW_BUDGET);
        for _ in 0..101 {
            assert!(!budget.admit(&mut result, "/fields", json!(0)).unwrap());
            budget.increment(&mut result["response"]["omitted_fields"]);
            assert_eq!(budget.used, encoded_bytes(&result).unwrap());
        }
        assert_eq!(result["fields"].as_array().unwrap().len(), 1);
        assert_eq!(result["response"]["truncated"], true);
    }

    #[test]
    fn omissions_are_explicit_and_response_stays_bounded_without_losing_failure_counts() {
        let assertion = json!({"path":format!("/{}", "p".repeat(1500)), "op":"eq",
            "expected":"x".repeat(1500),"actual":"y".repeat(1500),"passed":false,"actual_exists":true});
        let full = json!({"passed":false,"tick":3,"seed":1,"state_hash":"exact",
            "snapshot":{"large":"z".repeat(100000),"null":null,"a/b":{"~key":7}},
            "assertions":vec![assertion;128],"fault":null});
        let compact = select(
            full.clone(),
            Some(&ScenarioResponse::Compact {
                paths: vec![
                    "/large".into(),
                    "/missing".into(),
                    "/null".into(),
                    "/a~1b/~0key".into(),
                ],
            }),
        )
        .unwrap();
        assert!(encoded_bytes(&compact).unwrap() <= MAX_COMPACT_BYTES);
        assert_eq!(compact["passed"], false);
        assert_eq!(compact["assertion_summary"]["failed"], 128);
        assert_eq!(compact["state_hash"], full["state_hash"]);
        assert_eq!(compact["response"]["truncated"], true);
        assert!(compact["response"]["omitted_assertions"].as_u64().unwrap() > 0);
        // Failure rows consume the budget first; fields may themselves be omitted.
        for row in compact["fields"].as_array().unwrap() {
            match row["path"].as_str().unwrap() {
                "/large" => {
                    assert!(row.get("value").is_none());
                    assert_eq!(row["omitted"]["value"]["encoded_bytes"], 100002);
                }
                "/missing" => assert_eq!(row["exists"], false),
                "/null" => {
                    assert_eq!(row["exists"], true);
                    assert_eq!(row["value"], Value::Null);
                }
                _ => assert_eq!(row["value"], 7),
            }
        }
        assert_eq!(
            select(full.clone(), Some(&ScenarioResponse::Full {})).unwrap(),
            full
        );
        assert_eq!(select(full.clone(), None).unwrap(), full);
    }

    #[test]
    fn platform_summary_and_hash_survive_compact_and_the_big_fields_are_named_as_omitted() {
        let full = json!({"passed":false,"assertions":[],"snapshot":{},
            "fault":{"code":"platform_mock_divergence","mock":"a","resolved":"b"},
            "platform_summary":{"requests":1,"grants":1,"receipts":0,"divergence":true},
            "resolved_request_sha256":"f".repeat(64),
            "platform":{"requests":{"items":vec!["x".repeat(1000); 100],"truncated":0}},
            "resolved_request":{"actions":[]}});
        let compact = select(full, Some(&ScenarioResponse::Compact { paths: vec![] })).unwrap();
        assert_eq!(compact["passed"], false);
        assert_eq!(compact["fault"]["code"], "platform_mock_divergence");
        assert_eq!(compact["platform_summary"]["divergence"], true);
        assert_eq!(compact["resolved_request_sha256"], "f".repeat(64));
        assert!(compact.get("platform").is_none() && compact.get("resolved_request").is_none());
        let omitted = compact["response"]["omitted_state"].as_array().unwrap();
        assert!(
            omitted.contains(&json!("platform")) && omitted.contains(&json!("resolved_request"))
        );
    }

    #[test]
    fn oversized_details_and_faults_do_not_disguise_missing_or_null_values() {
        let full = json!({"passed":false,"assertions":[{"path":"/tick","op":"eq","expected":1,"actual":2,"actual_exists":true,"passed":false}],
            "snapshot":{"big":"🦀".repeat(1000),"nil":null},"fault":{"code":"failed","message":"x".repeat(90000),"other":"private"}});
        let compact = select(
            full,
            Some(&ScenarioResponse::Compact {
                paths: vec!["/big".into(), "/nil".into(), "/absent".into()],
            }),
        )
        .unwrap();
        assert_eq!(compact["fault"]["code"], "failed");
        assert!(compact["fault"].get("message").is_none());
        assert_eq!(
            compact["fault"]["omitted"]["message"]["encoded_bytes"],
            90002
        );
        assert_eq!(compact["fields"][0]["exists"], true);
        assert!(compact["fields"][0].get("value").is_none());
        assert_eq!(compact["fields"][1]["exists"], true);
        assert_eq!(compact["fields"][1]["value"], Value::Null);
        assert_eq!(compact["fields"][2]["exists"], false);
        assert_eq!(compact["assertions"][0]["actual"], 2);
    }

    #[test]
    fn projections_are_bounded_and_validate_pointer_escapes() {
        for paths in [
            vec!["bad".into()],
            vec!["/~2".into()],
            vec!["/a".into(); 33],
            vec![format!("/{}", "x".repeat(1024))],
        ] {
            assert!(ScenarioResponse::Compact { paths }.validate().is_err());
        }
        ScenarioResponse::Compact {
            paths: vec!["/a~1b/~0key".into()],
        }
        .validate()
        .unwrap();
        assert!(
            serde_json::from_value::<ScenarioResponse>(json!({"mode":"full","paths":["/tick"]}))
                .is_err()
        );
    }

    #[test]
    fn ui_failures_counts_and_continuation_verdicts_survive_compact_bounds() {
        let assertion = json!({"path":"/visible","op":"eq","expected":true,"actual":false,"actual_exists":true,"passed":false});
        let row = json!({"index":0,"at":2,"tick":1,"layout":{"big":"x".repeat(100000)},"assertions":vec![assertion;128],"passed":false});
        let summary = json!({"requested":1,"observed":1,"passed":0,"failed":1,"missing":0});
        let full = json!({"passed":false,"snapshot":{},"assertions":[],"fault":null,
            "ui_observations":[row.clone()],"ui_observation_summary":summary,
            "continuation":{"passed":false,"checkpoint_at":2,"continued_input_frames":1,"fault":null,
                "ui_observations_match":true,"restored_ui_observation_summary":summary,"restored_ui_observations":[row]}});
        let compact = select(full, Some(&ScenarioResponse::Compact { paths: vec![] })).unwrap();
        assert!(encoded_bytes(&compact).unwrap() <= MAX_COMPACT_BYTES);
        assert_eq!(compact["passed"], false);
        assert_eq!(compact["ui_observation_summary"], summary);
        assert_eq!(
            compact["ui_observations"][0]["assertion_summary"]["failed"],
            128
        );
        assert_eq!(
            compact["ui_observations"][0]["assertions"][0]["actual"],
            false
        );
        assert_eq!(compact["continuation"]["ui_observations_match"], true);
        assert_eq!(
            compact["continuation"]["restored_ui_observation_summary"],
            summary
        );
        assert!(compact["ui_observations"][0].get("layout").is_none());
        assert!(
            compact["response"]["omitted_state"]
                .as_array()
                .unwrap()
                .contains(&json!("ui_observations[].layout"))
        );
    }

    #[test]
    fn selected_fields_receive_budget_before_passing_ui_assertion_details() {
        let assertion = json!({"path":"/text","op":"eq","expected":"x".repeat(1500),"actual":"x".repeat(1500),"actual_exists":true,"passed":true});
        let full = json!({"passed":true,"snapshot":{"selected":7},"assertions":[],"fault":null,
            "ui_observation_summary":{"requested":1,"observed":1,"passed":1,"failed":0,"missing":0},
            "ui_observations":[{"index":0,"at":0,"tick":0,"layout":{},"passed":true,"assertions":vec![assertion;128]}]});
        let compact = select(
            full,
            Some(&ScenarioResponse::Compact {
                paths: vec!["/selected".into()],
            }),
        )
        .unwrap();
        assert_eq!(compact["fields"][0]["value"], 7);
        assert_eq!(compact["response"]["omitted_fields"], 0);
        assert!(
            compact["response"]["omitted_ui_assertions"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert_eq!(
            compact["ui_observations"][0]["assertion_summary"]["passed"],
            128
        );
        assert!(encoded_bytes(&compact).unwrap() <= MAX_COMPACT_BYTES);
    }
}
