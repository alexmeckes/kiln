//! Backwards-compatible re-export facade over [`engine_cli_inspect::self_teach`] plus
//! MCP/CLI surface integration tests.

pub use engine_cli_inspect::self_teach::*;

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::mcp::{compact_tool_definitions, core_tool_definitions, tool_definitions};
    use serde_json::{Value, json};

    #[test]
    fn core_mcp_surface_stays_under_12_kib_and_contains_full_discover() {
        let core = core_tool_definitions();
        assert_eq!(core.len(), CORE_MCP_TOOLS.len());
        let bytes = serde_json::to_vec(&core).unwrap().len();
        assert!(
            bytes < 12_288,
            "expected default Core MCP surface < 12 KiB, got {bytes} B"
        );
        let discover = core.iter().find(|t| t["name"] == "kiln_discover").unwrap();
        assert_eq!(
            discover["inputSchema"]["properties"]["request"],
            crate::discovery::request_schema()
        );
        for expected in ["kiln_see", "kiln_playtest", "kiln_why", "kiln_set"] {
            assert!(
                core.iter().any(|t| t["name"] == expected),
                "expected Core MCP surface to include {expected}"
            );
        }
        let full = tool_definitions();
        let compact = compact_tool_definitions();
        assert!(full.len() > core.len());
        assert_eq!(full.len(), compact.len());
        for name in CORE_MCP_TOOLS {
            assert!(
                full.iter().any(|t| t["name"] == *name),
                "core tool {name} missing from tool_definitions()"
            );
        }
    }

    #[test]
    fn every_mcp_tool_has_an_object_working_example() {
        for tool in tool_definitions() {
            let name = tool["name"].as_str().unwrap();
            let example = working_example_for_tool(name, &tool["inputSchema"]);
            let obj = example.as_object().unwrap_or_else(|| {
                panic!("expected object working_example for {name}, got {example}")
            });
            let allowed: Vec<String> = tool["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            let required: Vec<String> = tool["inputSchema"]["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            validate_tool_arguments(name, name, &tool, &allowed, &required, None, obj)
                .unwrap_or_else(|err| {
                    panic!("working_example for {name} failed schema validation: {err:?}")
                });
        }
    }

    #[test]
    fn single_pass_validation_reports_all_missing_unknown_and_invalid_fields_together() {
        let defs = tool_definitions();
        let set_def = defs.iter().find(|t| t["name"] == "kiln_set").unwrap();
        let allowed: Vec<String> = set_def["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let required: Vec<String> = set_def["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();

        let bad_args = json!({
            "scne": "scenes/main.scene.json",
            "dry_run": "yes"
        });
        let err = validate_tool_arguments(
            "kiln_set",
            "kiln_set",
            set_def,
            &allowed,
            &required,
            None,
            bad_args.as_object().unwrap(),
        )
        .unwrap_err();

        assert_eq!(err.code, "invalid_arguments");
        assert_eq!(err.details["unknown_fields"], json!(["scne"]));
        assert_eq!(
            err.details["missing_fields"],
            json!(["component", "entity", "value"])
        );
        let invalid = err.details["invalid_fields"].as_array().unwrap();
        assert_eq!(invalid.len(), 1);
        assert_eq!(invalid[0]["field"], "dry_run");
        assert_eq!(invalid[0]["expected"], "boolean");
        assert_eq!(invalid[0]["actual"], "string");
        assert!(err.details["working_example"].is_object());
        assert_eq!(
            err.details["working_example"]["component"],
            "engine.transform3d@1"
        );
        assert!(
            err.details["cli_example"]
                .as_str()
                .unwrap()
                .contains("kiln set")
        );
    }

    #[test]
    fn feedback_working_examples_deserialize_for_both_mcp_and_cli() {
        let mcp_example = working_example_for_tool("kiln_feedback", &json!({}));
        let parsed_mcp: crate::toolchain::feedback::FeedbackRequest = serde_json::from_value(
            mcp_example["request"].clone(),
        )
        .expect("MCP kiln_feedback working_example.request must deserialize as FeedbackRequest");
        assert_eq!(parsed_mcp.scenario.ticks, 60);

        let cli_example = working_example_for_operation("feedback", None);
        let parsed_cli: crate::scenario::ScenarioRequest = serde_json::from_value(cli_example)
            .expect("CLI feedback working_example must deserialize as ScenarioRequest");
        assert_eq!(parsed_cli.ticks, 60);
    }
}
