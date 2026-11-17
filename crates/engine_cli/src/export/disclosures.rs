//! Merged data-safety disclosures of the enabled modules and the game's declared file
//! (`release/declared-disclosures.json`, `engine.declared-disclosures@1`).
use super::modules::DataType;
use crate::{CliError, store::read_bounded};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) const DECLARED_PATH: &str = "release/declared-disclosures.json";
const FORMAT: &str = "engine.declared-disclosures@1";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // The store-facing fields are read by REL-6 and REL-10.
pub(crate) struct Declared {
    pub format: String,
    pub date: String,
    pub data_types: Vec<DataType>,
    pub ads: bool,
    pub account_deletion: bool,
    #[serde(default)]
    pub notes: String,
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Declared, CliError> {
    let declared: Declared = serde_json::from_slice(bytes).map_err(|e| {
        CliError::new(
            "disclosure_invalid",
            format!("Invalid declared-disclosures.json: {e}"),
            json!({}),
        )
    })?;
    if declared.format != FORMAT {
        return Err(CliError::new(
            "disclosure_invalid",
            "declared-disclosures.json needs format engine.declared-disclosures@1",
            json!({"format":declared.format}),
        ));
    }
    Ok(declared)
}

/// The game's declared file, when it has one.
pub(crate) fn load(project: &Path) -> Result<Option<(Declared, Vec<u8>)>, CliError> {
    let path = project.join(DECLARED_PATH);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = read_bounded(&path, 1024 * 1024)?;
    Ok(Some((parse(&bytes)?, bytes)))
}

/// `disclosure_undeclared` for any merged type, purpose or linking the declared file lacks.
pub(crate) fn check(merged: &[DataType], declared: &Declared) -> Result<(), CliError> {
    let mut missing = Vec::new();
    for need in merged {
        let found = declared.data_types.iter().find(|d| d.kind == need.kind);
        let lacks: Vec<&String> = need
            .purpose
            .iter()
            .filter(|p| found.is_none_or(|d| !d.purpose.contains(p)))
            .collect();
        if found.is_none() || !lacks.is_empty() || (need.linked && found.is_some_and(|d| !d.linked))
        {
            missing.push(json!({"type":need.kind,"purposes":lacks,"linked":need.linked}));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(CliError::new(
            "disclosure_undeclared",
            "Enabled modules collect data that release/declared-disclosures.json does not declare",
            json!({"undeclared":missing}),
        ))
    }
}

/// `disclosures.json` of the export: the merged data types, sorted.
pub(crate) fn merged_json(merged: &[DataType]) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(&json!({
        "format":"engine.disclosures@1","host":"android",
        "data_types":merged.iter().map(data_type_json).collect::<Vec<_>>(),
    }))
    .expect("serializes");
    bytes.push(b'\n');
    bytes
}

fn data_type_json(d: &DataType) -> Value {
    json!({"type":d.kind,"purpose":d.purpose,"linked":d.linked,"tracking":d.tracking})
}

/// The data types of a `disclosures.json` written by [`merged_json`].
pub(crate) fn read_merged(bytes: &[u8]) -> Result<Vec<DataType>, String> {
    #[derive(Deserialize)]
    struct File {
        data_types: Vec<DataType>,
    }
    serde_json::from_slice::<File>(bytes)
        .map(|f| f.data_types)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(kind: &str, purposes: &[&str], linked: bool) -> DataType {
        DataType {
            kind: kind.into(),
            purpose: purposes.iter().map(|p| p.to_string()).collect(),
            linked,
            tracking: "none".into(),
        }
    }
    fn declared(types: Vec<DataType>) -> Declared {
        Declared {
            format: FORMAT.into(),
            date: "2026-12-01".into(),
            data_types: types,
            ads: false,
            account_deletion: false,
            notes: String::new(),
        }
    }

    #[test]
    fn an_exact_declaration_passes_and_any_gap_fails() {
        let merged = vec![data("device_id", &["analytics", "diagnostics"], false)];
        assert!(check(&merged, &declared(merged.clone())).is_ok());
        assert!(check(&[], &declared(vec![])).is_ok());
        let wider = declared(vec![data(
            "device_id",
            &["analytics", "diagnostics", "ads"],
            true,
        )]);
        assert!(check(&merged, &wider).is_ok(), "declaring more is allowed");
        for lacking in [
            declared(vec![]),
            declared(vec![data("device_id", &["analytics"], false)]),
            declared(vec![data(
                "crash_logs",
                &["analytics", "diagnostics"],
                false,
            )]),
        ] {
            let error = check(&merged, &lacking).unwrap_err();
            assert_eq!(error.code, "disclosure_undeclared");
        }
        let linked = vec![data("device_id", &["analytics"], true)];
        assert!(
            check(
                &linked,
                &declared(vec![data("device_id", &["analytics"], false)])
            )
            .is_err()
        );
    }

    #[test]
    fn the_merged_file_round_trips_and_the_declared_schema_is_closed() {
        let merged = vec![data("crash_logs", &["diagnostics"], false)];
        assert_eq!(read_merged(&merged_json(&merged)).unwrap(), merged);
        assert!(parse(br#"{"format":"engine.declared-disclosures@1","date":"d","data_types":[],"ads":false,"account_deletion":false}"#).is_ok());
        assert!(parse(br#"{"format":"engine.declared-disclosures@1","date":"d","data_types":[],"ads":false,"account_deletion":false,"extra":1}"#).is_err());
        assert!(parse(br#"{"format":"other","date":"d","data_types":[],"ads":false,"account_deletion":false}"#).is_err());
    }
}
